"""Private durable storage for the standalone Amaran control engine.

Ownership: storage lane. The store holds everything needed to operate the
lights after the vendor desktop application and its database are deleted:

* complete mesh credentials/device keys and provisioning metadata (private),
* fixtures, groups, scenes, presets, quick actions, workspaces and settings,
* an immutable copy of every source row (private, lossless),
* a one-time copy of the vendor product/fixture capability catalog.

Public methods never return net/app keys, device keys, MAC addresses, account
tokens or raw source rows. Private data is only available through the private
mesh_config() method for the transport/SDK lanes.

Trust boundary: every kind/id and every member reference is validated here.
Invalid input raises ValueError with safe messages (no values).
"""

from __future__ import annotations

import copy
import hashlib
import json
import os
import plistlib
import re
import secrets
import sqlite3
import threading
import uuid as uuidlib
from contextlib import contextmanager
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Iterator

from . import migration

# data_model.base.ModelBase.State in the installed desktop app. The enum is
# ordered Added, Modified, Deleted, Synced and observed live rows are 3
# (Synced), so the values are 0..3 in that order. Deleted rows are retained
# in the vendor DB as tombstones and must not become public collection items.
LIFECYCLE_ADDED = 0
LIFECYCLE_MODIFIED = 1
LIFECYCLE_DELETED = 2
LIFECYCLE_SYNCED = 3

ACTIVE_LIFECYCLES = {LIFECYCLE_ADDED, LIFECYCLE_MODIFIED, LIFECYCLE_SYNCED}
LIFECYCLE_NAMES = {
    LIFECYCLE_ADDED: "added",
    LIFECYCLE_MODIFIED: "modified",
    LIFECYCLE_DELETED: "deleted",
    LIFECYCLE_SYNCED: "synced",
}

COLLECTION_KINDS = ("groups", "scenes", "presets", "quick_actions", "workspaces")
_KIND_ALIASES = {
    "group": "groups",
    "scene": "scenes",
    "preset": "presets",
    "quick_action": "quick_actions",
    "quickshot": "quick_actions",
    "quickshots": "quick_actions",
    "quick-shots": "quick_actions",
    "workspace": "workspaces",
}

CONTROL_MODES = {
    "power",
    "brightness",
    "cct",
    "hsi",
    "rgb",
    "effect",
    "fan",
    "boost",
    "identify",
}
CONTROL_KEYS = {
    "mode",
    "on",
    "brightness",
    "cct",
    "hue",
    "saturation",
    "gm",
    "effect",
    "parameters",
}
STATE_KEYS = CONTROL_KEYS | {"online", "observed_at"}

_RESERVED_ITEM_KEYS = {
    "raw",
    "source_rows",
    "net_key",
    "app_key",
    "netKey",
    "appKey",
    "device_key",
    "deviceKey",
    "token",
    "access_token",
    "refresh_token",
    "password",
    "secret",
}
_SECRET_SETTING_RE = re.compile(
    r"token|secret|password|passwd|credential|auth|session|refresh|bearer|"
    r"oauth|jwt|signature|sign|api[_-]?key|access[_-]?key|private[_-]?key|"
    r"account|email|phone|user|login|key",
    re.IGNORECASE,
)

_MAX_ID_LEN = 128
_MAX_NAME_LEN = 512
_MAX_ITEM_BYTES = 1024 * 1024

_EFFECT_NAME_MAP = {
    "paparazzi": "paparazzi",
    "fireworks": "fireworks",
    "faulty_bulb": "fault_bulb",
    "lightning": "lightning",
    "tv": "tv",
    "pulsing": "pulsing",
    "strobe": "strobe",
    "explosion": "explosion",
    "club_lights": "club_lights",
    "candle": "candle",
    "fire": "fire",
    "welding": "welding",
    "cop_car": "cop_car",
    "color_chase": "color_chase",
    "party_lights": "party_lights",
}


def _now() -> str:
    return datetime.now(timezone.utc).replace(microsecond=0).isoformat()


def _json_dumps(value: Any) -> str:
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


def _json_loads(text: str | None, default: Any = None) -> Any:
    if not text:
        return default
    try:
        return json.loads(text)
    except (TypeError, ValueError):
        return default


def _jsonable(value: Any) -> Any:
    if isinstance(value, bytes):
        return {"__bytes_hex__": value.hex()}
    if isinstance(value, (str, int, float, bool)) or value is None:
        return value
    if isinstance(value, dict):
        return {str(k): _jsonable(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [_jsonable(v) for v in value]
    return str(value)


def _iso_from_millis(value: Any) -> str | None:
    try:
        millis = int(value)
    except (TypeError, ValueError):
        return None
    # Vendor timestamps are Unix milliseconds. Guard against seconds.
    if millis <= 0:
        return None
    if millis < 10_000_000_000:
        millis *= 1000
    try:
        return datetime.fromtimestamp(millis / 1000, tz=timezone.utc).replace(
            microsecond=0
        ).isoformat()
    except (OverflowError, OSError, ValueError):
        return None


def _uuid_text(value: Any) -> str | None:
    if value is None:
        return None
    text = str(value).strip()
    if not text:
        return None
    plain = text.replace("-", "")
    if len(plain) == 32:
        try:
            return str(uuidlib.UUID(plain))
        except ValueError:
            pass
    return text


def _slug(name: str) -> str:
    text = re.sub(r"^amaran\s+", "", (name or "").strip(), flags=re.IGNORECASE)
    text = text.replace("#", "")
    text = re.sub(r"[^0-9A-Za-z]+", "-", text).strip("-").lower()
    return text or "fixture"


def _unique_key(base: str, used: set[str]) -> str:
    candidate = base
    counter = 2
    while candidate in used:
        candidate = f"{base}-{counter}"
        counter += 1
    used.add(candidate)
    return candidate


def _state_int(value: Any) -> int | None:
    if value is None:
        return None
    try:
        return int(value)
    except (TypeError, ValueError):
        return None


def _is_public_row(row: dict[str, Any]) -> tuple[bool, str]:
    """Return (public, lifecycle_name). Tombstones are never public."""
    raw = _state_int(row.get("state"))
    if raw is None:
        return True, "unknown"
    if raw in ACTIVE_LIFECYCLES:
        return True, LIFECYCLE_NAMES[raw]
    if raw == LIFECYCLE_DELETED:
        return False, "deleted"
    return False, "unknown"


def _to_int(value: Any) -> int | None:
    if value is None or isinstance(value, bool):
        return None
    try:
        return int(value)
    except (TypeError, ValueError):
        return None


def _to_bool(value: Any) -> bool | None:
    if value is None:
        return None
    if isinstance(value, bool):
        return value
    if isinstance(value, (int, float)):
        return bool(value)
    if isinstance(value, str):
        lowered = value.strip().lower()
        if lowered in ("1", "true", "yes", "on"):
            return True
        if lowered in ("0", "false", "no", "off"):
            return False
    return None


def _is_sdk_owned_fixture(raw: Any) -> bool:
    """True only for fixtures created by SDK pairing.

    Vendor-owned fixtures may also carry source=sdk-provision after an SDK
    update, so that field alone is not ownership. Explicit fixture_origin is
    authoritative; the legacy check only covers SDK-created rows that predate
    the marker and therefore have no vendor row fields at all.
    """
    if not isinstance(raw, dict):
        return False
    origin = raw.get("fixture_origin")
    if isinstance(origin, str) and origin.strip().casefold() == "sdk":
        return True
    if raw.get("managed_by") == "sdk":
        return True
    return (
        raw.get("source") == "sdk-provision"
        and "uuid" not in raw
        and "node_address" not in raw
    )


def _normalize_hex(value: Any, byte_length: int, label: str) -> str:
    if isinstance(value, bytes):
        text = value.hex()
    elif isinstance(value, str):
        text = (
            value.strip()
            .replace(":", "")
            .replace("-", "")
            .replace(" ", "")
        )
    else:
        raise ValueError(f"{label} must be hex")
    if len(text) != byte_length * 2 or re.fullmatch(r"[0-9A-Fa-f]+", text) is None:
        raise ValueError(f"{label} must be {byte_length}-byte hex")
    return text.upper()


def _normalize_hex_optional(value: Any, byte_length: int, label: str) -> str | None:
    if value is None or value == "":
        return None
    try:
        return _normalize_hex(value, byte_length, label)
    except (TypeError, ValueError):
        return None


def _normalize_composition(value: Any, label: str) -> str:
    if isinstance(value, bytes):
        text = value.hex()
    elif isinstance(value, str):
        text = value.strip().replace(":", "").replace("-", "").replace(" ", "")
    else:
        raise ValueError(f"{label} must be hex")
    if not text or len(text) % 2 or re.fullmatch(r"[0-9A-Fa-f]+", text) is None:
        raise ValueError(f"{label} must be non-empty hex")
    return text.upper()


def _mesh_uuid_key(value: Any) -> str | None:
    if value is None:
        return None
    text = str(value).strip().lower()
    if not text:
        return None
    plain = text.replace("-", "")
    if len(plain) == 32 and re.fullmatch(r"[0-9a-f]+", plain):
        return plain
    return text


def _validate_id(value: Any, label: str = "id") -> str:
    if not isinstance(value, str):
        raise ValueError(f"{label} must be a string")
    if not value or len(value) > _MAX_ID_LEN:
        raise ValueError(f"{label} must be 1-{_MAX_ID_LEN} characters")
    if value != value.strip() or any(ord(ch) < 32 for ch in value):
        raise ValueError(f"{label} contains invalid characters")
    return value


def _validate_name(value: Any, label: str = "name") -> str:
    if not isinstance(value, str):
        raise ValueError(f"{label} must be a string")
    if len(value) > _MAX_NAME_LEN:
        raise ValueError(f"{label} is too long")
    return value


def _validate_control(control: Any, *, target: bool = False) -> dict[str, Any]:
    if not isinstance(control, dict):
        raise ValueError("control must be an object")
    allowed = set(CONTROL_KEYS)
    if target:
        allowed.add("target")
    unknown = set(control) - allowed
    if unknown:
        raise ValueError("control contains unsupported fields")
    clean: dict[str, Any] = {}
    for key, value in control.items():
        if key == "mode":
            if not isinstance(value, str) or value not in CONTROL_MODES:
                raise ValueError("control.mode is invalid")
            clean[key] = value
        elif key == "on":
            if not isinstance(value, bool):
                raise ValueError("control.on must be a boolean")
            clean[key] = value
        elif key in ("brightness", "saturation"):
            if isinstance(value, bool) or not isinstance(value, (int, float)):
                raise ValueError(f"control.{key} must be a number")
            if value < 0 or value > 100:
                raise ValueError(f"control.{key} must be 0..100")
            clean[key] = value
        elif key == "cct":
            if isinstance(value, bool) or not isinstance(value, (int, float)):
                raise ValueError("control.cct must be a number")
            if value < 1000 or value > 20000:
                raise ValueError("control.cct is outside 1000..20000 K")
            clean[key] = value
        elif key == "hue":
            if isinstance(value, bool) or not isinstance(value, (int, float)):
                raise ValueError("control.hue must be a number")
            if value < 0 or value > 360:
                raise ValueError("control.hue must be 0..360")
            clean[key] = value
        elif key == "gm":
            if isinstance(value, bool) or not isinstance(value, (int, float)):
                raise ValueError("control.gm must be a number")
            if value < -100 or value > 100:
                raise ValueError("control.gm is outside -100..100")
            clean[key] = value
        elif key == "effect":
            if isinstance(value, bool) or not isinstance(value, (str, int)):
                raise ValueError("control.effect must be a string or integer")
            if isinstance(value, str) and not value.strip():
                raise ValueError("control.effect must not be empty")
            clean[key] = value
        elif key == "parameters":
            if not isinstance(value, dict):
                raise ValueError("control.parameters must be an object")
            clean[key] = value
        elif key == "target":
            if not isinstance(value, str) or not value:
                raise ValueError("control.target must be a non-empty string")
            clean[key] = value
    return clean


def _looks_sensitive_setting(key: str) -> bool:
    return bool(_SECRET_SETTING_RE.search(key))


class Store:
    """Durable private store rooted at home."""

    def __init__(self, home: Path):
        self.home = Path(home).expanduser().resolve()
        migration.ensure_private_dir(self.home)
        self._path = migration.private_db_path(self.home)
        existed = self._path.exists()
        if not existed:
            # Create the database with private permissions before SQLite
            # touches it, so there is no 0644 window on a fresh install.
            descriptor = os.open(
                self._path, os.O_CREAT | os.O_RDWR | os.O_EXCL, 0o600
            )
            os.close(descriptor)
        self._conn: sqlite3.Connection | None = sqlite3.connect(
            str(self._path),
            isolation_level=None,
            check_same_thread=False,
        )
        migration.configure(self._conn)
        migration.migrate(self._conn)
        migration.ensure_private_file(self._path)
        if not existed:
            migration.ensure_private_file(self._path)
        self._lock = threading.RLock()
        self._closed = False

    # ------------------------------------------------------------------
    # lifecycle / transactions
    # ------------------------------------------------------------------
    def _connection(self) -> sqlite3.Connection:
        if self._conn is None or self._closed:
            raise RuntimeError("store is closed")
        return self._conn

    @contextmanager
    def _tx(self) -> Iterator[sqlite3.Connection]:
        with self._lock:
            conn = self._connection()
            conn.execute("BEGIN IMMEDIATE")
            try:
                yield conn
            except BaseException:
                conn.execute("ROLLBACK")
                raise
            else:
                conn.execute("COMMIT")

    def close(self) -> None:
        with self._lock:
            if self._closed:
                return
            self._closed = True
            if self._conn is not None:
                try:
                    self._conn.close()
                finally:
                    self._conn = None

    # ------------------------------------------------------------------
    # snapshot
    # ------------------------------------------------------------------
    def snapshot(self) -> dict[str, Any]:
        """Return the safe public snapshot (no connection/version fields)."""
        with self._lock:
            conn = self._connection()
            fixtures: list[dict[str, Any]] = []
            fixture_caps: dict[str, Any] = {}
            for row in conn.execute(
                """
                SELECT id, key, name, address, model, capabilities, state
                FROM fixtures ORDER BY rowid
                """
            ):
                caps = _json_loads(row[5], {}) or {}
                state = _json_loads(row[6], None)
                fixture = {
                    "id": row[0],
                    "key": row[1],
                    "name": row[2],
                    "address": row[3],
                    "model": row[4],
                    "capabilities": caps,
                    "state": state,
                }
                fixtures.append(fixture)
                fixture_caps[row[0]] = caps

            collections: dict[str, list[dict[str, Any]]] = {
                kind: [] for kind in COLLECTION_KINDS
            }
            for row in conn.execute(
                "SELECT kind, data FROM collections ORDER BY rowid"
            ):
                kind = row[0]
                if kind in collections:
                    item = _json_loads(row[1], None)
                    if isinstance(item, dict):
                        collections[kind].append(item)

            settings: dict[str, Any] = {}
            for key, value in conn.execute(
                "SELECT key, value FROM settings ORDER BY rowid"
            ):
                if _looks_sensitive_setting(key):
                    continue
                settings[key] = _json_loads(value, value)

            capabilities = {
                "catalog": self._catalog_summary_locked(conn),
                "fixtures": fixture_caps,
            }

            return {
                "fixtures": fixtures,
                "groups": collections["groups"],
                "scenes": collections["scenes"],
                "presets": collections["presets"],
                "quick_actions": collections["quick_actions"],
                "workspaces": collections["workspaces"],
                "settings": settings,
                "capabilities": capabilities,
            }

    def _catalog_summary_locked(self, conn: sqlite3.Connection) -> dict[str, Any]:
        meta = {
            row[0]: row[1]
            for row in conn.execute("SELECT key, value FROM catalog")
        }
        imported = "fixture_catalog" in meta and "product_catalog" in meta
        products = _json_loads(meta.get("product_catalog"), [])
        descriptors = _json_loads(meta.get("fixture_catalog"), {})
        return {
            "imported": bool(imported),
            "source": "amaran-desktop" if imported else None,
            "version": _json_loads(meta.get("source_version"), None)
            if "source_version" in meta
            else None,
            "imported_at": _json_loads(meta.get("imported_at"), None)
            if "imported_at" in meta
            else None,
            "products": len(products) if isinstance(products, list) else 0,
            "fixture_configs": len(descriptors)
            if isinstance(descriptors, dict)
            else 0,
        }

    def bootstrap_catalog(self) -> dict[str, Any]:
        """Copy an explicit AMARAN_CATALOG_PATH catalog into this store.

        A fresh standalone profile has no vendor application-support directory
        to import from. This reads the capability JSON assets, copies them into
        a private <home>/catalog directory and records them in the private
        catalog table. It never opens the vendor database or its runtime.
        """
        configured = os.environ.get("AMARAN_CATALOG_PATH", "").strip()
        if not configured:
            return {
                "available": False,
                "imported": False,
                "reason": "not_configured",
            }
        source = Path(configured).expanduser()
        base = source if source.is_dir() else source.parent
        config_dir = self._config_dir_for(base)
        if config_dir is None:
            raise ValueError(
                "AMARAN_CATALOG_PATH must contain product.json "
                "and fixture_config.json"
            )
        assets: dict[str, bytes] = {}
        for name in (
            "product.json",
            "fixture_config.json",
            "source_types.json",
            "metadata.json",
        ):
            path = config_dir / name
            if not path.is_file():
                continue
            try:
                raw = path.read_bytes()
            except OSError:
                raise ValueError(f"catalog asset is unreadable: {name}") from None
            if len(raw) > 64 * 1024 * 1024:
                raise ValueError(f"catalog asset is too large: {name}")
            assets[name] = raw
        if "product.json" not in assets or "fixture_config.json" not in assets:
            raise ValueError(
                "catalog is missing product.json or fixture_config.json"
            )
        try:
            products = json.loads(assets["product.json"].decode("utf-8"))
            descriptors = json.loads(
                assets["fixture_config.json"].decode("utf-8")
            )
        except (UnicodeDecodeError, ValueError):
            raise ValueError("catalog assets are not valid JSON") from None
        if not isinstance(products, list) or not isinstance(descriptors, dict):
            raise ValueError("catalog assets have an unsupported shape")
        source_types = None
        if "source_types.json" in assets:
            try:
                source_types = json.loads(
                    assets["source_types.json"].decode("utf-8")
                )
            except (UnicodeDecodeError, ValueError):
                source_types = None
        version = None
        if "metadata.json" in assets:
            try:
                metadata = json.loads(assets["metadata.json"].decode("utf-8"))
            except (UnicodeDecodeError, ValueError):
                metadata = None
            if isinstance(metadata, dict) and str(
                metadata.get("source_app") or ""
            ).strip().casefold() == "amaran desktop":
                value = metadata.get("source_version")
                if isinstance(value, str) and value.strip():
                    version = value.strip()

        stored = self._stored_catalog()
        if stored is not None and self._catalog_score(stored) >= (
            len(descriptors),
            len(products),
        ):
            return {
                "available": True,
                "imported": False,
                "reason": "already_present",
                "products": len(products),
                "fixture_configs": len(descriptors),
                "version": version,
            }

        destination = self.home / "catalog"
        try:
            same_directory = config_dir.resolve() == destination.resolve()
        except OSError:
            same_directory = False
        copied = False
        if not same_directory:
            migration.ensure_private_dir(destination)
            for name, raw in assets.items():
                target = destination / name
                descriptor = os.open(
                    target, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600
                )
                try:
                    view = memoryview(raw)
                    while view:
                        written = os.write(descriptor, view)
                        view = view[written:]
                    os.fsync(descriptor)
                finally:
                    os.close(descriptor)
                migration.ensure_private_file(target)
            copied = True

        now = _now()
        values = {
            "product_catalog": _json_dumps(products),
            "fixture_catalog": _json_dumps(descriptors),
            "source_types": _json_dumps(source_types),
            "source_version": _json_dumps(version),
            "imported_at": _json_dumps(now),
        }
        with self._tx() as conn:
            for key, value in values.items():
                conn.execute(
                    """
                    INSERT INTO catalog(key, value, updated_at) VALUES (?, ?, ?)
                    ON CONFLICT(key) DO UPDATE SET
                        value = excluded.value,
                        updated_at = excluded.updated_at
                    """,
                    (key, value, now),
                )
        return {
            "available": True,
            "imported": True,
            "reason": None,
            "products": len(products),
            "fixture_configs": len(descriptors),
            "version": version,
            "assets_copied": copied,
        }

    def create_network(self, name: str | None = None) -> dict[str, Any]:
        """Create a fresh mesh only when nothing in the store can be lost.

        The caller must handle the private configuration; this method never
        returns net/app keys. No vendor runtime is read or written.
        """
        if name is None:
            mesh_name = "amaran"
        else:
            mesh_name = _validate_name(name, "network name").strip()
            if not mesh_name:
                raise ValueError("network name must not be empty")
            if any(ord(char) < 32 for char in mesh_name):
                raise ValueError("network name contains invalid characters")
        net_key = secrets.token_hex(16).upper()
        app_key = secrets.token_hex(16).upper()
        mesh_uuid = uuidlib.uuid4().hex.upper()
        group_all = 0xC000
        now = _now()
        config = {
            "netKey": net_key,
            "appKey": app_key,
            "groupAll": group_all,
            "broadcastAll": True,
            "meshName": mesh_name,
            "meshUUID": mesh_uuid,
            "ivIndex": 0,
            "sequenceNumber": 0,
            "lights": [],
            "updated_at": now,
        }
        with self._tx() as conn:
            if conn.execute("SELECT COUNT(*) FROM fixtures").fetchone()[0]:
                raise ValueError(
                    "store already contains fixtures; refusing to replace it"
                )
            if conn.execute("SELECT COUNT(*) FROM collections").fetchone()[0]:
                raise ValueError(
                    "store already contains collections; refusing to replace it"
                )
            if conn.execute("SELECT COUNT(*) FROM source_tables").fetchone()[0]:
                raise ValueError(
                    "store was imported from amaran Desktop; "
                    "refusing to create a different network"
                )
            if conn.execute("SELECT COUNT(*) FROM source_rows").fetchone()[0]:
                raise ValueError(
                    "store contains imported source rows; "
                    "refusing to create a different network"
                )
            row = conn.execute(
                "SELECT config FROM mesh WHERE singleton = 1"
            ).fetchone()
            existing = _json_loads(row[0], {}) if row else {}
            if isinstance(existing, dict) and any(
                existing.get(key)
                for key in (
                    "netKey",
                    "net_key",
                    "appKey",
                    "app_key",
                )
            ):
                raise ValueError(
                    "store already contains a mesh network; refusing to replace it"
                )
            conn.execute(
                """
                INSERT INTO mesh(singleton, config, updated_at)
                VALUES (1, ?, ?)
                ON CONFLICT(singleton) DO UPDATE SET
                    config = excluded.config,
                    updated_at = excluded.updated_at
                """,
                (_json_dumps(config), now),
            )
        return {
            "created": True,
            "mesh": {
                "name": mesh_name,
                "meshUUID": mesh_uuid,
                "groupAll": group_all,
                "broadcastAll": True,
                "fixtures": 0,
            },
        }

    # ------------------------------------------------------------------
    # local binding tombstones
    # ------------------------------------------------------------------
    @staticmethod
    def _network_fingerprint(net_key: Any) -> str | None:
        """Return a one-way network id without storing the net key."""
        normalized = _normalize_hex_optional(net_key, 16, "netKey")
        if normalized is None:
            return None
        return hashlib.sha256(
            ("amaran-network:" + normalized).encode("utf-8")
        ).hexdigest()

    @staticmethod
    def _binding_id(
        network_id: str, mac: Any, device_key: Any
    ) -> str | None:
        """Return a stable hash of one physical provisioning binding.

        The address is deliberately excluded: a stale vendor row can move
        address and remain the same binding. The device key changes on a
        fresh provisioning, which keeps a re-paired light from being blocked.
        """
        normalized_mac = _normalize_hex_optional(mac, 6, "mac")
        normalized_key = _normalize_hex_optional(device_key, 16, "deviceKey")
        if normalized_mac is None or normalized_key is None:
            return None
        material = network_id + "|" + normalized_mac + "|" + normalized_key
        return hashlib.sha256(material.encode("utf-8")).hexdigest()

    def _local_binding_ids(self, network_id: str) -> set[str]:
        """Return tombstones for one network only (never another mesh)."""
        with self._lock:
            conn = self._connection()
            return {
                str(row[0])
                for row in conn.execute(
                    "SELECT binding_id FROM local_bindings "
                    "WHERE network_id = ?",
                    (network_id,),
                )
            }

    # ------------------------------------------------------------------
    # private mesh configuration
    # ------------------------------------------------------------------
    def mesh_config(self) -> dict[str, Any]:
        """Return the private mesh configuration (contains secrets)."""
        with self._lock:
            conn = self._connection()
            row = conn.execute("SELECT config FROM mesh WHERE singleton = 1").fetchone()
            if not row:
                return {}
            return _json_loads(row[0], {}) or {}

    @staticmethod
    def _normalize_sdk_light(light: Any, index: int) -> dict[str, Any]:
        label = f"lights[{index}]"
        if not isinstance(light, dict):
            raise ValueError(f"{label} must be an object")
        address = light.get("address")
        if isinstance(address, bool) or not isinstance(address, int):
            raise ValueError(f"{label}.address must be an integer")
        if address < 2 or address > 0x7FFF:
            raise ValueError(f"{label}.address must be 2..32767")
        mac = _normalize_hex(
            light.get("mac") or light.get("macAddress") or light.get("mac_address"),
            6,
            f"{label}.mac",
        )
        device_uuid = _normalize_hex(
            light.get("deviceUUID") or light.get("device_uuid"),
            16,
            f"{label}.deviceUUID",
        )
        device_key = _normalize_hex(
            light.get("deviceKey") or light.get("device_key"),
            16,
            f"{label}.deviceKey",
        )
        composition = _normalize_composition(
            light.get("compositionData") or light.get("composition_data"),
            f"{label}.compositionData",
        )

        def optional_text(key: str, max_length: int = 512) -> str | None:
            value = light.get(key)
            if value is None:
                return None
            if not isinstance(value, str):
                raise ValueError(f"{label}.{key} must be a string")
            text = value.strip()
            if len(text) > max_length or any(ord(ch) < 32 for ch in text):
                raise ValueError(f"{label}.{key} contains invalid characters")
            return text or None

        def optional_id(key: str) -> str | None:
            value = optional_text(key, 128)
            if value is None:
                return None
            return _validate_id(value, f"{label}.{key}")

        def version_text(*keys: str) -> str | None:
            value = None
            for key in keys:
                if key in light and light[key] is not None:
                    value = light[key]
                    break
            if value is None:
                return None
            if isinstance(value, bool) or not isinstance(value, (str, int, float)):
                raise ValueError(f"{label}.{keys[0]} must be a version value")
            text = str(value).strip()
            return text or None

        name = light.get("name")
        if name is None:
            name = ""
        if not isinstance(name, str):
            raise ValueError(f"{label}.name must be a string")
        name = name.strip()
        if len(name) > 512 or any(ord(ch) < 32 for ch in name):
            raise ValueError(f"{label}.name contains invalid characters")

        fast_raw = light.get("fastProvisionSupported")
        if fast_raw is None:
            fast_raw = light.get("fast_provision_supported")
        capabilities = light.get("capabilities")

        return {
            "id": optional_id("id"),
            "key": optional_id("key"),
            "name": name,
            "address": address,
            "mac": mac,
            "device_uuid": device_uuid,
            "device_key": device_key,
            "composition": composition,
            "code": optional_text("code", 64) or "",
            "model": optional_text("model", 512),
            "capabilities": capabilities if isinstance(capabilities, dict) else None,
            "fast_provision_supported": _to_bool(fast_raw),
            "versions": {
                "control_hw_version": version_text(
                    "controlHwVersion", "control_hw_version"
                ),
                "control_software_version": version_text(
                    "controlSoftwareVersion", "control_software_version"
                ),
                "driver_hardware_version": version_text(
                    "driverHardwareVersion", "driver_hardware_version"
                ),
                "driver_software_version": version_text(
                    "driverSoftwareVersion", "driver_software_version"
                ),
                "ble_software_version": version_text(
                    "bleSoftwareVersion", "ble_software_version"
                ),
                "ble_hardware_version": version_text(
                    "bleHardwareVersion", "ble_hardware_version"
                ),
            },
        }

    @staticmethod
    def _product_for_model(
        resources: dict[str, Any] | None, model: str | None
    ) -> dict[str, Any] | None:
        if not resources or not resources.get("available") or not model:
            return None
        target = str(model).strip().casefold()
        if not target:
            return None
        products = resources.get("products")
        if not isinstance(products, list):
            return None
        for product in products:
            if not isinstance(product, dict):
                continue
            if str(product.get("name") or "").strip().casefold() == target:
                return product
        return None

    def apply_sdk_config(self, config: dict[str, Any]) -> dict[str, Any]:
        """Merge a successful SDK private mesh config without losing fixtures."""
        if not isinstance(config, dict):
            raise ValueError("config must be an object")
        net_key = _normalize_hex(
            config.get("netKey") or config.get("net_key"), 16, "netKey"
        )
        app_key = _normalize_hex(
            config.get("appKey") or config.get("app_key"), 16, "appKey"
        )
        group_raw = config.get("groupAll")
        if group_raw is None:
            group_raw = config.get("group_all")
        if group_raw is None:
            group_raw = 0xC000
        if isinstance(group_raw, bool) or not isinstance(group_raw, int):
            raise ValueError("groupAll must be an integer")
        if group_raw < 0 or group_raw > 0xFFFF:
            raise ValueError("groupAll must be 0..65535")
        group_all = group_raw

        raw_lights = config.get("lights")
        if raw_lights is None:
            raw_lights = []
        if not isinstance(raw_lights, list):
            raise ValueError("lights must be a list")
        lights = [
            self._normalize_sdk_light(light, index)
            for index, light in enumerate(raw_lights)
        ]

        address_seen: set[int] = set()
        uuid_seen: set[str] = set()
        mac_seen: set[str] = set()
        id_seen: set[str] = set()
        for light in lights:
            if light["address"] in address_seen:
                raise ValueError("duplicate unicast address in SDK config")
            address_seen.add(light["address"])
            if light["device_uuid"] in uuid_seen:
                raise ValueError("duplicate deviceUUID in SDK config")
            uuid_seen.add(light["device_uuid"])
            if light["mac"] in mac_seen:
                raise ValueError("duplicate MAC in SDK config")
            mac_seen.add(light["mac"])
            if light["id"] is not None:
                if light["id"] in id_seen:
                    raise ValueError("duplicate fixture id in SDK config")
                id_seen.add(light["id"])

        def config_int(
            primary: str, alternate: str, label: str, maximum: int
        ) -> int | None:
            supplied = primary in config or alternate in config
            if not supplied:
                return None
            value = config.get(primary, config.get(alternate))
            if isinstance(value, bool) or not isinstance(value, int):
                raise ValueError(f"{label} must be an integer")
            if value < 0 or value > maximum:
                raise ValueError(f"{label} is out of range")
            return value

        incoming_iv = config_int("ivIndex", "iv_index", "ivIndex", 0xFFFFFFFF)
        incoming_sequence = config_int(
            "sequenceNumber", "sequence_number", "sequenceNumber", 0xFFFFFF
        )
        incoming_mesh_uuid = config.get("meshUUID") or config.get("mesh_uuid")
        if incoming_mesh_uuid is not None and not isinstance(incoming_mesh_uuid, str):
            raise ValueError("meshUUID must be a string")

        resources = self._stored_catalog()
        warnings: list[str] = []
        now = _now()

        with self._tx() as conn:
            mesh_row = conn.execute(
                "SELECT config FROM mesh WHERE singleton = 1"
            ).fetchone()
            existing_mesh = _json_loads(mesh_row[0], {}) if mesh_row else {}
            if not isinstance(existing_mesh, dict):
                existing_mesh = {}

            existing_net_raw = existing_mesh.get("netKey") or existing_mesh.get(
                "net_key"
            )
            existing_app_raw = existing_mesh.get("appKey") or existing_mesh.get(
                "app_key"
            )
            existing_net = _normalize_hex_optional(
                existing_net_raw, 16, "stored netKey"
            )
            existing_app = _normalize_hex_optional(
                existing_app_raw, 16, "stored appKey"
            )
            if existing_net_raw not in (None, "") and existing_net is None:
                raise ValueError("stored mesh netKey is invalid")
            if existing_app_raw not in (None, "") and existing_app is None:
                raise ValueError("stored mesh appKey is invalid")
            if existing_net is not None and existing_net != net_key:
                raise ValueError(
                    "netKey does not match the stored mesh; refusing to replace it"
                )
            if existing_app is not None and existing_app != app_key:
                raise ValueError(
                    "appKey does not match the stored mesh; refusing to replace it"
                )
            network_matched = existing_net is not None and existing_app is not None

            existing_group_all_raw = existing_mesh.get("groupAll")
            if existing_group_all_raw is None:
                existing_group_all_raw = existing_mesh.get("group_all")
            existing_group_all = _to_int(existing_group_all_raw)
            if existing_group_all_raw is not None and existing_group_all is None:
                raise ValueError("stored mesh groupAll is invalid")
            if existing_group_all is not None and existing_group_all != group_all:
                raise ValueError(
                    "groupAll does not match the stored mesh; refusing to change it"
                )

            existing_mesh_uuid = existing_mesh.get("meshUUID") or existing_mesh.get(
                "mesh_uuid"
            )
            existing_uuid_key = _mesh_uuid_key(existing_mesh_uuid)
            incoming_uuid_key = _mesh_uuid_key(incoming_mesh_uuid)
            if (
                existing_uuid_key is not None
                and incoming_uuid_key is not None
                and existing_uuid_key != incoming_uuid_key
            ):
                raise ValueError(
                    "meshUUID does not match the stored mesh; refusing to replace it"
                )

            merged_config = dict(existing_mesh)
            merged_config["netKey"] = (
                existing_net_raw if existing_net is not None else net_key
            )
            merged_config["appKey"] = (
                existing_app_raw if existing_app is not None else app_key
            )
            merged_config["groupAll"] = group_all
            mesh_name = existing_mesh.get("meshName") or existing_mesh.get(
                "mesh_name"
            )
            if not isinstance(mesh_name, str) or not mesh_name.strip():
                mesh_name = config.get("meshName") or config.get("mesh_name")
            if not isinstance(mesh_name, str) or not mesh_name.strip():
                mesh_name = "amaran"
            merged_config["meshName"] = mesh_name.strip()
            merged_uuid = existing_mesh_uuid or incoming_mesh_uuid
            if merged_uuid is not None:
                merged_config["meshUUID"] = merged_uuid

            existing_iv_raw = existing_mesh.get("ivIndex")
            if existing_iv_raw is None:
                existing_iv_raw = existing_mesh.get("iv_index")
            existing_iv = _to_int(existing_iv_raw)
            if existing_iv_raw is not None and existing_iv is None:
                raise ValueError("stored mesh ivIndex is invalid")
            iv_index = existing_iv
            if incoming_iv is not None:
                if iv_index is not None and incoming_iv < iv_index:
                    warnings.append("iv_index_not_lowered")
                iv_index = incoming_iv if iv_index is None else max(iv_index, incoming_iv)
            if iv_index is not None:
                merged_config["ivIndex"] = iv_index

            existing_sequence_raw = existing_mesh.get("sequenceNumber")
            if existing_sequence_raw is None:
                existing_sequence_raw = existing_mesh.get("sequence_number")
            existing_sequence = _to_int(existing_sequence_raw)
            if existing_sequence_raw is not None and existing_sequence is None:
                raise ValueError("stored mesh sequenceNumber is invalid")
            sequence_number = existing_sequence
            if incoming_sequence is not None:
                if sequence_number is not None and incoming_sequence < sequence_number:
                    warnings.append("sequence_number_not_lowered")
                sequence_number = (
                    incoming_sequence
                    if sequence_number is None
                    else max(sequence_number, incoming_sequence)
                )
            if sequence_number is not None:
                merged_config["sequenceNumber"] = sequence_number

            existing_lights_raw = existing_mesh.get("lights")
            existing_lights = (
                [dict(light) for light in existing_lights_raw if isinstance(light, dict)]
                if isinstance(existing_lights_raw, list)
                else []
            )
            existing_lights_by_id: dict[str, dict[str, Any]] = {}
            for light in existing_lights:
                light_id = light.get("id")
                if isinstance(light_id, str) and light_id:
                    existing_lights_by_id.setdefault(light_id, light)

            records: list[dict[str, Any]] = []
            rows = conn.execute(
                """
                SELECT id, key, name, address, model, capabilities, state,
                       node_name, source_uuid, lifecycle, updated_at, raw
                FROM fixtures ORDER BY rowid
                """
            ).fetchall()
            for row in rows:
                raw = _json_loads(row[11], {})
                if not isinstance(raw, dict):
                    raw = {}
                light = existing_lights_by_id.get(str(row[0]), {})

                def pick(*keys: str) -> Any:
                    for source in (raw, light):
                        for key in keys:
                            value = source.get(key)
                            if value is None:
                                continue
                            if isinstance(value, str) and not value.strip():
                                continue
                            return value
                    return None

                versions = {
                    "control_hw_version": pick(
                        "control_hw_version", "controlHwVersion"
                    ),
                    "control_software_version": pick(
                        "control_software_version", "controlSoftwareVersion"
                    ),
                    "driver_hardware_version": pick(
                        "driver_hardware_version", "driverHardwareVersion"
                    ),
                    "driver_software_version": pick(
                        "driver_software_version", "driverSoftwareVersion"
                    ),
                    "ble_software_version": pick(
                        "ble_software_version", "bleSoftwareVersion"
                    ),
                    "ble_hardware_version": pick(
                        "ble_hardware_version", "bleHardwareVersion"
                    ),
                }
                capabilities = _json_loads(row[5], {})
                if not isinstance(capabilities, dict):
                    capabilities = {}
                record = {
                    "id": str(row[0]),
                    "key": str(row[1]),
                    "name": str(row[2]),
                    "address": row[3],
                    "model": row[4],
                    "capabilities": capabilities,
                    "state": row[6],
                    "node_name": row[7],
                    "source_uuid": row[8],
                    "lifecycle": row[9],
                    "updated_at": row[10],
                    "raw": raw,
                    "code": str(pick("code") or ""),
                    "device_uuid": _normalize_hex_optional(
                        pick("device_uuid", "deviceUUID"), 16, "deviceUUID"
                    ),
                    "mac": _normalize_hex_optional(
                        pick("mac_address", "mac", "macAddress"), 6, "mac"
                    ),
                    "device_key": _normalize_hex_optional(
                        pick("device_key", "deviceKey"), 16, "deviceKey"
                    ),
                    "composition": _normalize_hex_optional(
                        pick("composition_data", "compositionData"), 4096, "compositionData"
                    ),
                    "fast_provision_supported": _to_bool(
                        pick("fast_provision_supported", "fastProvisionSupported")
                    ),
                    "versions": versions,
                }
                records.append(record)

            def add_index(
                mapping: dict[Any, list[dict[str, Any]]], key: Any, record: dict[str, Any]
            ) -> None:
                if key is None or key == "":
                    return
                mapping.setdefault(key, []).append(record)

            by_id: dict[str, list[dict[str, Any]]] = {}
            by_uuid: dict[str, list[dict[str, Any]]] = {}
            by_mac: dict[str, list[dict[str, Any]]] = {}
            by_address: dict[int, list[dict[str, Any]]] = {}
            used_keys: set[str] = set()
            for record in records:
                add_index(by_id, record["id"], record)
                add_index(by_uuid, record["device_uuid"], record)
                add_index(by_mac, record["mac"], record)
                add_index(by_address, record["address"], record)
                if record["key"]:
                    used_keys.add(record["key"])

            applied: list[dict[str, Any]] = []
            added_ids: list[str] = []
            updated_ids: list[str] = []
            resolved_capabilities = 0
            for light in lights:
                id_hits = by_id.get(light["id"], []) if light["id"] else []
                uuid_hits = by_uuid.get(light["device_uuid"], [])
                mac_hits = by_mac.get(light["mac"], [])
                for hits in (id_hits, uuid_hits, mac_hits):
                    if len(hits) > 1:
                        raise ValueError("ambiguous existing fixture device identity")
                candidates = {
                    record["id"]: record
                    for record in [*id_hits, *uuid_hits, *mac_hits]
                }
                if len(candidates) > 1:
                    raise ValueError("device identity conflicts with multiple fixtures")
                existing = next(iter(candidates.values())) if candidates else None

                if existing is not None:
                    matched_by_identity = bool(uuid_hits or mac_hits)
                    if id_hits and not matched_by_identity:
                        if existing["device_uuid"] or existing["mac"]:
                            raise ValueError(
                                "fixture id already belongs to a different device"
                            )
                    address_hits = by_address.get(light["address"], [])
                    if any(
                        record["id"] != existing["id"] for record in address_hits
                    ):
                        raise ValueError(
                            "unicast address already assigned to a different fixture"
                        )
                    fixture_id = existing["id"]
                    is_new = False
                else:
                    if by_address.get(light["address"]):
                        raise ValueError(
                            "unicast address already assigned to a different fixture"
                        )
                    fixture_id = str(
                        uuidlib.uuid5(
                            uuidlib.NAMESPACE_URL,
                            "amaran-sdk-fixture:" + light["device_uuid"],
                        )
                    )
                    if fixture_id in by_id:
                        raise ValueError(
                            "device identity collides with an existing fixture"
                        )
                    is_new = True

                # A local rename must survive a merge of a stale SDK private
                # config, so its marker wins over the worker's old display name.
                local_name = None
                if existing is not None:
                    raw_name = existing["raw"].get("local_name")
                    if isinstance(raw_name, str) and raw_name.strip():
                        local_name = raw_name.strip()
                name = local_name or light["name"] or (
                    existing["name"] if existing is not None else ""
                )
                if not name:
                    name = f"Light {light['address']}"
                if existing is not None and existing["key"]:
                    key = existing["key"]
                else:
                    key = _unique_key(_slug(light["key"] or name), used_keys)

                code = light["code"] or (
                    existing["code"] if existing is not None else ""
                )
                model = light["model"] or (
                    str(existing["model"]).strip()
                    if existing is not None and existing["model"]
                    else ""
                )
                product = None
                if resources and resources.get("available"):
                    if code:
                        product = self._lookup_product(resources, code)
                    if product is None and model:
                        product = self._product_for_model(resources, model)
                    if product is None:
                        product = self._product_for_model(
                            resources, _model_from_name(name)
                        )
                    if product is not None:
                        if not code:
                            code = str(product.get("hex") or "").strip()
                        if not model:
                            model = str(product.get("name") or "").strip()
                if not model:
                    model = _model_from_name(name)

                versions = {
                    key_name: (
                        light["versions"].get(key_name)
                        or (
                            existing["versions"].get(key_name)
                            if existing is not None
                            else None
                        )
                    )
                    for key_name in (
                        "control_hw_version",
                        "control_software_version",
                        "driver_hardware_version",
                        "driver_software_version",
                        "ble_software_version",
                        "ble_hardware_version",
                    )
                }
                hardware = versions.get("control_hw_version") or ""
                capabilities = self._capabilities_for(
                    resources or {"available": False}, code, str(hardware)
                )
                if (
                    not capabilities.get("known")
                    and existing is not None
                    and existing["capabilities"].get("known")
                ):
                    capabilities = existing["capabilities"]
                if capabilities.get("known"):
                    resolved_capabilities += 1

                fast = light["fast_provision_supported"]
                if fast is None and existing is not None:
                    fast = existing["fast_provision_supported"]

                raw = dict(existing["raw"]) if existing is not None else {}
                if is_new:
                    raw["fixture_origin"] = "sdk"
                raw_updates = {
                    "mac_address": light["mac"],
                    "device_key": light["device_key"],
                    "device_uuid": light["device_uuid"],
                    "composition_data": light["composition"],
                    "code": code,
                    "fast_provision_supported": fast,
                    "source": "sdk-provision",
                    "sdk_updated_at": now,
                }
                raw_updates.update(versions)
                for raw_key, raw_value in raw_updates.items():
                    if raw_value is not None:
                        raw[raw_key] = raw_value

                record = {
                    "id": fixture_id,
                    "key": key,
                    "name": name,
                    "address": light["address"],
                    "model": model,
                    "capabilities": capabilities,
                    "state": existing["state"] if existing is not None else None,
                    "node_name": existing["node_name"] if existing is not None else None,
                    "source_uuid": (
                        existing["source_uuid"]
                        if existing is not None and existing["source_uuid"]
                        else fixture_id
                    ),
                    "lifecycle": (
                        existing["lifecycle"] if existing is not None else "synced"
                    ),
                    "updated_at": now,
                    "raw": raw,
                    "code": code,
                    "mac": light["mac"],
                    "device_uuid": light["device_uuid"],
                    "device_key": light["device_key"],
                    "composition": light["composition"],
                    "fast_provision_supported": fast,
                    "versions": versions,
                    "is_new": is_new,
                }
                applied.append(record)
                if is_new:
                    added_ids.append(fixture_id)
                else:
                    updated_ids.append(fixture_id)

            indices = {
                str(light.get("id")): index
                for index, light in enumerate(existing_lights)
                if light.get("id")
            }
            merged_lights = list(existing_lights)
            for record in applied:
                payload = {
                    "key": record["key"],
                    "id": record["id"],
                    "name": record["name"],
                    "mac": record["mac"],
                    "address": record["address"],
                    "code": record["code"],
                    "deviceKey": record["device_key"],
                    "deviceUUID": record["device_uuid"],
                    "compositionData": record["composition"],
                    "fastProvisionSupported": record["fast_provision_supported"],
                    "controlHwVersion": record["versions"].get(
                        "control_hw_version"
                    ),
                    "controlSoftwareVersion": record["versions"].get(
                        "control_software_version"
                    ),
                    "driverHardwareVersion": record["versions"].get(
                        "driver_hardware_version"
                    ),
                    "driverSoftwareVersion": record["versions"].get(
                        "driver_software_version"
                    ),
                    "bleSoftwareVersion": record["versions"].get(
                        "ble_software_version"
                    ),
                    "bleHardwareVersion": record["versions"].get(
                        "ble_hardware_version"
                    ),
                    "nodeName": record["node_name"],
                    "model": record["model"],
                    "capabilities": record["capabilities"],
                    "source": "sdk-provision",
                }
                index = indices.get(record["id"])
                if index is not None:
                    merged = dict(merged_lights[index])
                    merged.update(payload)
                    merged_lights[index] = merged
                else:
                    indices[record["id"]] = len(merged_lights)
                    merged_lights.append(payload)
            merged_config["lights"] = merged_lights
            merged_config["updated_at"] = now

            for record in applied:
                conn.execute(
                    """
                    INSERT INTO fixtures(
                        id, key, name, address, model, capabilities, state,
                        node_name, source_uuid, lifecycle, updated_at, raw
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET
                        key = excluded.key,
                        name = excluded.name,
                        address = excluded.address,
                        model = excluded.model,
                        capabilities = excluded.capabilities,
                        node_name = excluded.node_name,
                        source_uuid = excluded.source_uuid,
                        lifecycle = excluded.lifecycle,
                        updated_at = excluded.updated_at,
                        raw = excluded.raw
                    """,
                    (
                        record["id"],
                        record["key"],
                        record["name"],
                        record["address"],
                        record["model"],
                        _json_dumps(record["capabilities"]),
                        record["state"],
                        record["node_name"],
                        record["source_uuid"],
                        record["lifecycle"],
                        record["updated_at"],
                        _json_dumps(record["raw"]),
                    ),
                )

            new_ids = [record["id"] for record in applied if record["is_new"]]
            all_group_added = 0
            all_group_created = False
            if new_ids:
                all_row = None
                for group_id, data in conn.execute(
                    "SELECT id, data FROM collections WHERE kind = 'groups' ORDER BY rowid"
                ):
                    item = _json_loads(data, None)
                    if not isinstance(item, dict):
                        continue
                    item_name = str(item.get("name") or "").strip().casefold()
                    if (
                        item.get("is_all")
                        or item_name == "all"
                        or item.get("address") == group_all
                    ):
                        all_row = (str(group_id), item)
                        break
                if all_row is not None:
                    group_id, item = all_row
                    fixture_ids = item.get("fixture_ids")
                    if not isinstance(fixture_ids, list):
                        fixture_ids = []
                    fixture_ids = list(fixture_ids)
                    for fixture_id in new_ids:
                        if fixture_id not in fixture_ids:
                            fixture_ids.append(fixture_id)
                            all_group_added += 1
                    item["fixture_ids"] = fixture_ids
                    item["updated_at"] = now
                    if item.get("address") is None:
                        item["address"] = group_all
                    if "is_all" not in item:
                        item["is_all"] = True
                    conn.execute(
                        "UPDATE collections SET data = ?, updated_at = ? "
                        "WHERE kind = 'groups' AND id = ?",
                        (_json_dumps(item), now, group_id),
                    )
                else:
                    all_fixture_ids = [
                        str(row[0])
                        for row in conn.execute(
                            "SELECT id FROM fixtures ORDER BY rowid"
                        )
                    ]
                    group_id = str(
                        uuidlib.uuid5(
                            uuidlib.NAMESPACE_URL,
                            "amaran-all-group:"
                            + str(merged_config.get("meshUUID") or net_key),
                        )
                    )
                    item = {
                        "id": group_id,
                        "name": "All",
                        "fixture_ids": all_fixture_ids,
                        "type": 1,
                        "address": group_all,
                        "is_all": True,
                        "lifecycle": "active",
                        "updated_at": now,
                    }
                    conn.execute(
                        """
                        INSERT INTO collections(
                            kind, id, name, data, origin, lifecycle, updated_at, raw
                        ) VALUES ('groups', ?, 'All', ?, 'local', 'active', ?, '{}')
                        """,
                        (group_id, _json_dumps(item), now),
                    )
                    all_group_added = len(new_ids)
                    all_group_created = True

            conn.execute(
                """
                INSERT INTO mesh(singleton, config, updated_at)
                VALUES (1, ?, ?)
                ON CONFLICT(singleton) DO UPDATE SET
                    config = excluded.config,
                    updated_at = excluded.updated_at
                """,
                (_json_dumps(merged_config), now),
            )
            total_fixtures = conn.execute(
                "SELECT COUNT(*) FROM fixtures"
            ).fetchone()[0]

        return {
            "ok": True,
            "mesh": {
                "matched": network_matched,
                "groupAll": group_all,
                "lights": len(merged_lights),
            },
            "fixtures": {
                "added": len(added_ids),
                "updated": len(updated_ids),
                "total": int(total_fixtures),
                "added_ids": added_ids,
                "updated_ids": updated_ids,
            },
            "all_group": {
                "fixture_ids_added": all_group_added,
                "created": all_group_created,
            },
            "capabilities": {
                "resolved": resolved_capabilities,
                "unknown": len(applied) - resolved_capabilities,
            },
            "warnings": warnings,
        }

    # ------------------------------------------------------------------
    # fixtures state
    # ------------------------------------------------------------------
    def update_fixture_state(self, id: str, state: dict[str, Any] | None) -> None:
        fixture_id = _validate_id(id, "fixture id")
        with self._tx() as conn:
            row = conn.execute(
                "SELECT state FROM fixtures WHERE id = ?", (fixture_id,)
            ).fetchone()
            if not row:
                raise ValueError("unknown fixture id")
            if state is None:
                payload: str | None = None
            else:
                prior = _json_loads(row[0], None)
                merged = dict(prior) if isinstance(prior, dict) else {}
                merged.update(state)
                if "observed_at" not in state:
                    merged.pop("observed_at", None)
                clean = self._validate_state(merged, prior)
                try:
                    payload = _json_dumps(clean)
                except (TypeError, ValueError):
                    raise ValueError("state must be JSON serializable") from None
            conn.execute(
                "UPDATE fixtures SET state = ? WHERE id = ?", (payload, fixture_id)
            )

    def _validate_state(
        self, state: Any, prior: dict[str, Any] | None = None
    ) -> dict[str, Any]:
        if not isinstance(state, dict):
            raise ValueError("state must be an object")
        unknown = set(state) - STATE_KEYS
        if unknown:
            raise ValueError("state contains unsupported fields")
        clean: dict[str, Any] = {}
        if "online" in state:
            if not isinstance(state["online"], bool):
                raise ValueError("state.online must be a boolean readback value")
            clean["online"] = state["online"]
        elif isinstance(prior, dict) and isinstance(prior.get("online"), bool):
            # A partial readback may omit online; carry the last observed
            # value rather than inventing one.
            clean["online"] = prior["online"]
        else:
            raise ValueError("state.online must be a boolean readback value")
        if "on" in state:
            if not isinstance(state["on"], bool):
                raise ValueError("state.on must be a boolean")
            clean["on"] = state["on"]
        for key in ("brightness", "saturation"):
            if key in state:
                value = state[key]
                if isinstance(value, bool) or not isinstance(value, (int, float)):
                    raise ValueError(f"state.{key} must be a number")
                if value < 0 or value > 100:
                    raise ValueError(f"state.{key} must be 0..100")
                clean[key] = value
        if "cct" in state:
            value = state["cct"]
            if isinstance(value, bool) or not isinstance(value, (int, float)):
                raise ValueError("state.cct must be a number")
            if value < 1000 or value > 20000:
                raise ValueError("state.cct is outside 1000..20000 K")
            clean["cct"] = value
        if "hue" in state:
            value = state["hue"]
            if isinstance(value, bool) or not isinstance(value, (int, float)):
                raise ValueError("state.hue must be a number")
            if value < 0 or value > 360:
                raise ValueError("state.hue must be 0..360")
            clean["hue"] = value
        if "gm" in state:
            value = state["gm"]
            if isinstance(value, bool) or not isinstance(value, (int, float)):
                raise ValueError("state.gm must be a number")
            if value < -100 or value > 100:
                raise ValueError("state.gm is outside -100..100")
            clean["gm"] = value
        if "mode" in state:
            if state["mode"] not in CONTROL_MODES:
                raise ValueError("state.mode is invalid")
            clean["mode"] = state["mode"]
        if "effect" in state:
            value = state["effect"]
            if isinstance(value, bool) or not isinstance(value, (str, int)):
                raise ValueError("state.effect must be a string or integer")
            clean["effect"] = value
        if "parameters" in state:
            if not isinstance(state["parameters"], dict):
                raise ValueError("state.parameters must be an object")
            clean["parameters"] = state["parameters"]
        observed = state.get("observed_at")
        if observed is None:
            observed = _now()
        elif not isinstance(observed, str) or not observed:
            raise ValueError("state.observed_at must be an ISO timestamp string")
        clean["observed_at"] = observed
        return clean

    def rename_fixture(self, fixture_id: str, name: str) -> dict[str, Any]:
        """Rename a fixture locally and in the private SDK configuration.

        The fixture id, key, node name and all private device material are
        preserved. A local_name marker lets a later desktop re-import keep the
        local name instead of restoring the vendor name.
        """
        clean_id = _validate_id(fixture_id, "fixture id")
        clean_name = _validate_name(name, "name").strip()
        if not clean_name:
            raise ValueError("name must not be empty")
        if any(ord(char) < 32 for char in clean_name):
            raise ValueError("name contains invalid characters")
        now = _now()
        with self._tx() as conn:
            row = conn.execute(
                "SELECT id, key, name, address, model, capabilities, state, "
                "node_name, raw FROM fixtures WHERE id = ?",
                (clean_id,),
            ).fetchone()
            if not row:
                raise ValueError("unknown fixture id")
            raw = _json_loads(row[8], {})
            if not isinstance(raw, dict):
                raw = {}
            raw["local_name"] = clean_name
            conn.execute(
                "UPDATE fixtures SET name = ?, updated_at = ?, raw = ? "
                "WHERE id = ?",
                (clean_name, now, _json_dumps(raw), clean_id),
            )

            mesh_row = conn.execute(
                "SELECT config FROM mesh WHERE singleton = 1"
            ).fetchone()
            config = _json_loads(mesh_row[0], {}) if mesh_row else {}
            if not isinstance(config, dict):
                config = {}
            lights = config.get("lights")
            if not isinstance(lights, list):
                lights = []
            matches = [
                index
                for index, light in enumerate(lights)
                if isinstance(light, dict) and str(light.get("id")) == clean_id
            ]
            if not matches:
                raise ValueError("fixture has no private mesh configuration")
            if len(matches) > 1:
                raise ValueError("fixture private configuration is ambiguous")
            light = dict(lights[matches[0]])
            light["name"] = clean_name
            lights[matches[0]] = light
            config["lights"] = lights
            config["updated_at"] = now
            conn.execute(
                "UPDATE mesh SET config = ?, updated_at = ? "
                "WHERE singleton = 1",
                (_json_dumps(config), now),
            )
        return {
            "id": str(row[0]),
            "key": str(row[1]),
            "name": clean_name,
            "address": row[3],
            "model": row[4],
            "capabilities": _json_loads(row[5], {}),
            "state": _json_loads(row[6], None),
        }

    def forget_fixture(
        self, fixture_id: str, reason: str = "forgotten", *, reserve_to: int | None = None
    ) -> dict[str, Any]:
        """Forget a fixture locally and tombstone its provisioning binding.

        The tombstone is network-scoped and stores only one-way hashes. Import
        uses it to drop the stale vendor row while allowing a fresh pairing of
        the same physical MAC with a new device key. This is the local-only
        counterpart to a physical reset and never talks to the device.

        Groups and scenes lose the fixture id. Scene and quick-action controls
        are removed only when their target exactly matches the fixture id or
        key; other controls are preserved.
        """
        clean_id = _validate_id(fixture_id, "fixture id")
        if reason not in ("forgotten", "removed"):
            raise ValueError("reason must be forgotten or removed")
        if reserve_to is not None and (isinstance(reserve_to, bool) or not isinstance(reserve_to, int)
                                       or not 2 <= reserve_to <= 0x8000):
            raise ValueError("reserved unicast boundary must be 2..32768")
        references = {
            "groups": 0,
            "scenes": 0,
            "scene_controls": 0,
            "quick_actions": 0,
            "private_lights": 0,
        }
        now = _now()
        with self._tx() as conn:
            row = conn.execute(
                "SELECT key, name, address, model, capabilities, state, raw "
                "FROM fixtures WHERE id = ?",
                (clean_id,),
            ).fetchone()
            if not row:
                raise ValueError("unknown fixture id")
            key = str(row[0])
            raw = _json_loads(row[6], {})
            if not isinstance(raw, dict):
                raw = {}
            for kind in ("groups", "scenes"):
                for item_id, data in conn.execute(
                    "SELECT id, data FROM collections WHERE kind = ?",
                    (kind,),
                ).fetchall():
                    item = _json_loads(data, None)
                    if not isinstance(item, dict):
                        continue
                    fixture_ids = item.get("fixture_ids")
                    if not isinstance(fixture_ids, list):
                        continue
                    kept = [
                        value for value in fixture_ids if value != clean_id
                    ]
                    if len(kept) == len(fixture_ids):
                        continue
                    item["fixture_ids"] = kept
                    item["updated_at"] = now
                    conn.execute(
                        "UPDATE collections SET data = ?, updated_at = ? "
                        "WHERE kind = ? AND id = ?",
                        (_json_dumps(item), now, kind, item_id),
                    )
                    references[kind] += len(fixture_ids) - len(kept)

            for kind, item_id, data in conn.execute(
                "SELECT kind, id, data FROM collections "
                "WHERE kind IN ('scenes', 'quick_actions')",
            ).fetchall():
                item = _json_loads(data, None)
                if not isinstance(item, dict):
                    continue
                controls = item.get("controls")
                if not isinstance(controls, list):
                    continue
                kept = []
                removed = 0
                for control in controls:
                    target = (
                        control.get("target")
                        if isinstance(control, dict)
                        else None
                    )
                    if target == clean_id or (key and target == key):
                        removed += 1
                    else:
                        kept.append(control)
                if not removed:
                    continue
                item["controls"] = kept
                item["updated_at"] = now
                conn.execute(
                    "UPDATE collections SET data = ?, updated_at = ? "
                    "WHERE kind = ? AND id = ?",
                    (_json_dumps(item), now, kind, item_id),
                )
                if kind == "quick_actions":
                    references["quick_actions"] += removed
                else:
                    references["scene_controls"] += removed

            mesh_row = conn.execute(
                "SELECT config FROM mesh WHERE singleton = 1"
            ).fetchone()
            config: dict[str, Any] | None = None
            if mesh_row is not None:
                loaded = _json_loads(mesh_row[0], {})
                if isinstance(loaded, dict):
                    config = loaded
            lights = config.get("lights") if config is not None else None
            if not isinstance(lights, list):
                lights = []
            light = next(
                (
                    item
                    for item in lights
                    if isinstance(item, dict)
                    and str(item.get("id")) == clean_id
                ),
                None,
            )
            network_id = (
                self._network_fingerprint(
                    config.get("netKey") or config.get("net_key")
                )
                if config is not None
                else None
            )
            mac = light.get("mac") if isinstance(light, dict) else None
            if mac is None:
                mac = (
                    raw.get("mac_address")
                    or raw.get("mac")
                    or raw.get("macAddress")
                )
            device_key = (
                light.get("deviceKey") if isinstance(light, dict) else None
            )
            if device_key is None:
                device_key = raw.get("device_key") or raw.get("deviceKey")
            binding_id = (
                self._binding_id(network_id, mac, device_key)
                if network_id is not None
                else None
            )
            if binding_id is not None:
                conn.execute(
                    """
                    INSERT INTO local_bindings(
                        network_id, binding_id, fixture_id, fixture_key,
                        node_address, reason, created_at, updated_at
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                    ON CONFLICT(network_id, binding_id) DO UPDATE SET
                        fixture_id = excluded.fixture_id,
                        fixture_key = excluded.fixture_key,
                        node_address = excluded.node_address,
                        reason = excluded.reason,
                        updated_at = excluded.updated_at
                    """,
                    (
                        network_id,
                        binding_id,
                        clean_id,
                        key,
                        row[2],
                        reason,
                        now,
                        now,
                    ),
                )
            if config is not None:
                changed = False
                if reserve_to is not None and reserve_to > int(config.get("nextAddress") or 2):
                    config["nextAddress"] = reserve_to
                    changed = True
                kept = [
                    item
                    for item in lights
                    if not (
                        isinstance(item, dict)
                        and str(item.get("id")) == clean_id
                    )
                ]
                if len(kept) != len(lights):
                    references["private_lights"] = len(lights) - len(kept)
                    config["lights"] = kept
                    changed = True
                if config.get("broadcastAll") is not False:
                    config["broadcastAll"] = False
                    changed = True
                if changed:
                    config["updated_at"] = now
                    conn.execute(
                        "UPDATE mesh SET config = ?, updated_at = ? "
                        "WHERE singleton = 1",
                        (_json_dumps(config), now),
                    )
            conn.execute(
                "DELETE FROM fixtures WHERE id = ?", (clean_id,)
            )
        return {
            "id": clean_id,
            "key": key,
            "name": str(row[1]),
            "address": row[2],
            "model": row[3],
            "capabilities": _json_loads(row[4], {}),
            "state": _json_loads(row[5], None),
            "references": references,
            "local_binding": {
                "recorded": binding_id is not None,
                "reason": reason,
            },
            "broadcast_all": False if config is not None else None,
        }

    # ------------------------------------------------------------------
    # collection CRUD
    # ------------------------------------------------------------------
    @staticmethod
    def _kind(kind: Any) -> str:
        if not isinstance(kind, str):
            raise ValueError("kind must be a string")
        normalized = _KIND_ALIASES.get(kind, kind)
        if normalized not in COLLECTION_KINDS:
            raise ValueError("unsupported collection kind")
        return normalized

    def put(self, kind: str, item: dict[str, Any]) -> dict[str, Any]:
        normalized_kind = self._kind(kind)
        if not isinstance(item, dict):
            raise ValueError("item must be an object")
        with self._tx() as conn:
            clean = self._validate_item(normalized_kind, item)
            item_id = clean["id"]
            try:
                serialized = _json_dumps(clean)
            except (TypeError, ValueError):
                raise ValueError("item must be JSON serializable") from None
            if len(serialized.encode("utf-8")) > _MAX_ITEM_BYTES:
                raise ValueError("item is too large")
            now = _now()
            conn.execute(
                """
                INSERT INTO collections(kind, id, name, data, origin, lifecycle, updated_at, raw)
                VALUES (?, ?, ?, ?, 'local', 'active', ?, '{}')
                ON CONFLICT(kind, id) DO UPDATE SET
                    name = excluded.name,
                    data = excluded.data,
                    origin = 'local',
                    lifecycle = 'active',
                    updated_at = excluded.updated_at
                """,
                (normalized_kind, item_id, clean["name"], serialized, now),
            )
        return copy.deepcopy(clean)

    def _validate_item(self, kind: str, item: dict[str, Any]) -> dict[str, Any]:
        clean = copy.deepcopy(item)
        reserved = set(clean) & _RESERVED_ITEM_KEYS
        if reserved:
            raise ValueError("item contains reserved fields")
        if "id" not in clean:
            raise ValueError("item.id is required")
        clean["id"] = _validate_id(clean["id"])
        if "name" not in clean:
            raise ValueError("item.name is required")
        clean["name"] = _validate_name(clean["name"])
        clean["lifecycle"] = "active"

        if kind in ("groups", "scenes"):
            if "fixture_ids" not in clean:
                raise ValueError("item.fixture_ids is required")
            self._validate_fixture_ids(clean.get("fixture_ids"))

        if kind == "groups":
            if "type" in clean and clean["type"] is not None:
                if isinstance(clean["type"], bool) or not isinstance(clean["type"], int):
                    raise ValueError("group.type must be an integer")
            if "address" in clean and clean["address"] is not None:
                value = clean["address"]
                if isinstance(value, bool) or not isinstance(value, int):
                    raise ValueError("group.address must be an integer")
                if value < 0 or value > 0xFFFF:
                    raise ValueError("group.address must be 0..65535")
        elif kind == "presets":
            if "control" not in clean:
                raise ValueError("preset.control is required")
            clean["control"] = _validate_control(clean["control"])
            for field in ("category", "type"):
                if field in clean and clean[field] is not None:
                    if isinstance(clean[field], bool) or not isinstance(
                        clean[field], int
                    ):
                        raise ValueError(f"preset.{field} must be an integer")
        elif kind == "quick_actions":
            if "controls" not in clean:
                raise ValueError("item.controls is required")
            controls = clean.get("controls")
            if not isinstance(controls, list):
                raise ValueError("quick action controls must be a list")
            validated = []
            for control in controls:
                if not isinstance(control, dict) or "target" not in control:
                    raise ValueError("each quick action control needs a target")
                target = _validate_id(control["target"], "control target")
                target = self._resolve_target(target)
                cleaned_control = _validate_control(control, target=True)
                cleaned_control["target"] = target
                validated.append(cleaned_control)
            clean["controls"] = validated
        elif kind == "workspaces":
            if "layout" not in clean:
                raise ValueError("item.layout is required")
            layout = clean.get("layout")
            if not isinstance(layout, dict):
                raise ValueError("workspace.layout must be an object")
            clean["layout"] = layout
        return clean

    def _validate_fixture_ids(self, fixture_ids: Any) -> None:
        if not isinstance(fixture_ids, list):
            raise ValueError("fixture_ids must be a list")
        seen: set[str] = set()
        for value in fixture_ids:
            fixture_id = _validate_id(value, "fixture id")
            if fixture_id in seen:
                raise ValueError("fixture_ids contains duplicates")
            seen.add(fixture_id)
            if not self._fixture_exists(fixture_id):
                raise ValueError("fixture_ids references an unknown fixture")

    def _fixture_exists(self, fixture_id: str) -> bool:
        conn = self._connection()
        return (
            conn.execute(
                "SELECT 1 FROM fixtures WHERE id = ?", (fixture_id,)
            ).fetchone()
            is not None
        )

    def _resolve_target(self, target: str) -> str:
        if target == "all":
            return target
        if self._fixture_exists(target):
            return target
        conn = self._connection()
        row = conn.execute(
            "SELECT id FROM fixtures WHERE key = ?", (target,)
        ).fetchone()
        if row is not None:
            return row[0]
        if (
            conn.execute(
                "SELECT 1 FROM collections WHERE kind = 'groups' AND id = ?",
                (target,),
            ).fetchone()
            is not None
        ):
            return target
        raise ValueError("control target references an unknown fixture or group")

    def delete(self, kind: str, id: str) -> None:
        normalized_kind = self._kind(kind)
        item_id = _validate_id(id)
        with self._tx() as conn:
            if normalized_kind == "groups":
                exists = conn.execute(
                    "SELECT 1 FROM collections WHERE kind = 'groups' AND id = ?",
                    (item_id,),
                ).fetchone()
                if exists is None:
                    return
                referenced = 0
                for (data,) in conn.execute(
                    "SELECT data FROM collections WHERE kind = 'quick_actions'"
                ):
                    item = _json_loads(data, None)
                    if not isinstance(item, dict):
                        continue
                    controls = item.get("controls")
                    if not isinstance(controls, list):
                        continue
                    for control in controls:
                        if isinstance(control, dict) and control.get("target") == item_id:
                            referenced += 1
                            break
                if referenced:
                    raise ValueError(
                        f"group is referenced by {referenced} quick action(s); "
                        "update or delete those quick actions first"
                    )
            conn.execute(
                "DELETE FROM collections WHERE kind = ? AND id = ?",
                (normalized_kind, item_id),
            )

    # ------------------------------------------------------------------
    # settings
    # ------------------------------------------------------------------
    def set_settings(self, values: dict[str, Any]) -> dict[str, Any]:
        if not isinstance(values, dict):
            raise ValueError("settings values must be an object")
        clean: dict[str, Any] = {}
        for key, value in values.items():
            if not isinstance(key, str):
                raise ValueError("setting keys must be strings")
            if not key or len(key) > _MAX_ID_LEN or any(ord(ch) < 32 for ch in key):
                raise ValueError("setting key is invalid")
            try:
                encoded = _json_dumps(value)
            except (TypeError, ValueError):
                raise ValueError("setting value must be JSON serializable") from None
            if len(encoded.encode("utf-8")) > _MAX_ITEM_BYTES:
                raise ValueError("setting value is too large")
            clean[key] = value
        now = _now()
        with self._tx() as conn:
            for key, value in clean.items():
                conn.execute(
                    """
                    INSERT INTO settings(key, value, origin, updated_at)
                    VALUES (?, ?, 'local', ?)
                    ON CONFLICT(key) DO UPDATE SET
                        value = excluded.value,
                        origin = 'local',
                        updated_at = excluded.updated_at
                    """,
                    (key, _json_dumps(value), now),
                )
        return self._settings_snapshot()

    def _settings_snapshot(self) -> dict[str, Any]:
        with self._lock:
            conn = self._connection()
            result: dict[str, Any] = {}
            for key, value in conn.execute(
                "SELECT key, value FROM settings ORDER BY rowid"
            ):
                if _looks_sensitive_setting(key):
                    continue
                result[key] = _json_loads(value, value)
            return result

    # ------------------------------------------------------------------
    # desktop import
    # ------------------------------------------------------------------
    def import_desktop(self, path: Path | None = None) -> dict[str, Any]:
        """One-time read-only import of the vendor amaran.db.

        The vendor database is never opened again afterwards. All source rows
        are retained privately for lossless later transforms; public collection
        items are rebuilt with validated member references.
        """
        source_path = self._resolve_source_path(path)
        source = self._read_source(source_path)
        resources = self._load_desktop_resources(source_path)
        stored = self._stored_catalog()
        if not resources.get("available"):
            if stored is not None:
                resources = stored
        elif resources.get("origin") in ("installed", "explicit") and stored is not None:
            if self._catalog_score(stored) >= self._catalog_score(resources):
                # The bundle/packaged catalog can lag the catalog already
                # copied from the user's application-support folder. Never
                # downgrade a richer copied catalog.
                resources = stored
        workspaces = self._load_workspaces(source_path)
        parsed = self._parse_source(source, resources, workspaces)

        with self._tx() as conn:
            self._write_import(conn, source, parsed, resources)
            conn.execute(
                """
                INSERT INTO source_tables(table_name, row_count, imported_at)
                VALUES ('__summary__', ?, ?)
                ON CONFLICT(table_name) DO UPDATE SET
                    row_count = excluded.row_count,
                    imported_at = excluded.imported_at
                """,
                (parsed["source_row_count"], _now()),
            )
        return parsed["summary"]

    def _resolve_source_path(self, path: Path | None) -> Path:
        if path is not None:
            candidate = Path(path).expanduser()
            if candidate.is_dir():
                candidate = candidate / "amaran.db"
            if not candidate.exists():
                raise FileNotFoundError("amaran.db was not found at the given path")
            return candidate
        env = os.environ.get("AMARAN_DESKTOP_DB")
        if env:
            candidate = Path(env).expanduser()
            if candidate.exists():
                return candidate
        base = (
            Path.home() / "Library" / "Application Support" / "amaran Desktop"
        )
        candidates: list[Path] = []
        if base.is_dir():
            candidates = sorted(base.glob("*/amaran.db"), key=lambda p: p.stat().st_mtime)
        if not candidates:
            raise FileNotFoundError(
                "amaran Desktop database not found; log in to the desktop app once"
            )
        return candidates[-1]

    def _read_source(self, path: Path) -> dict[str, Any]:
        uri = path.resolve().as_uri() + "?mode=ro"
        try:
            con = sqlite3.connect(uri, uri=True)
        except sqlite3.Error:
            raise RuntimeError("could not open the amaran database read-only") from None
        con.row_factory = sqlite3.Row
        try:
            con.execute("PRAGMA query_only = ON")
            con.execute("BEGIN")
            names = [
                row[0]
                for row in con.execute(
                    "SELECT name FROM sqlite_master WHERE type = 'table' "
                    "AND name NOT LIKE 'sqlite_%'"
                )
            ]
            if "mesh" not in names or "fixtures" not in names:
                raise ValueError("unsupported amaran database schema")
            tables: dict[str, dict[str, Any]] = {}
            total = 0
            for name in names:
                rows: list[dict[str, Any]] = []
                quoted = '"' + name.replace('"', '""') + '"'
                cursor = con.execute(f"SELECT * FROM {quoted}")
                columns = [description[0] for description in cursor.description or []]
                for raw_row in cursor.fetchall():
                    record = {column: _jsonable(raw_row[column]) for column in columns}
                    rows.append(record)
                    total += 1
                tables[name] = {"columns": columns, "rows": rows}
            return {"tables": tables, "row_count": total}
        except sqlite3.Error:
            raise RuntimeError("could not read the amaran database") from None
        finally:
            try:
                con.rollback()
            except sqlite3.Error:
                pass
            con.close()

    @staticmethod
    def _config_dir_for(base: Path) -> Path | None:
        for candidate in (base, base / "config", base / "catalog"):
            if (candidate / "fixture_config.json").is_file() and (
                candidate / "product.json"
            ).is_file():
                return candidate
        return None

    def _load_desktop_resources(self, source_path: Path) -> dict[str, Any]:
        # Direct/explicit catalog first, then the catalog next to the source
        # database (the desktop app stores its current catalog in the
        # application-support root), then the app bundle fallback.  The bundle
        # can be older than the user's downloaded catalog, so it is never
        # allowed to silently replace a richer already-copied catalog.
        ordered: list[tuple[Path, str]] = []
        env = os.environ.get("AMARAN_CATALOG_PATH") or os.environ.get(
            "AMARAN_DESKTOP_RESOURCES"
        )
        if env:
            ordered.append((Path(env).expanduser(), "explicit"))
        seen: set[str] = set()
        for parent in list(source_path.parents)[:4]:
            ordered.append((parent, "support"))
        ordered.extend(
            [
                (
                    Path("/Applications/amaran Desktop.app/Contents/Resources"),
                    "installed",
                ),
                (
                    Path.home()
                    / "Applications"
                    / "amaran Desktop.app"
                    / "Contents"
                    / "Resources",
                    "installed",
                ),
            ]
        )
        chosen: Path | None = None
        origin = "installed"
        for base, candidate_origin in ordered:
            key = str(base.resolve()) if base.exists() else str(base)
            if key in seen:
                continue
            seen.add(key)
            config = self._config_dir_for(base)
            if config is not None:
                chosen = config
                origin = candidate_origin
                break
        if chosen is None:
            return {"available": False}
        try:
            products = json.loads((chosen / "product.json").read_text("utf-8"))
            descriptors = json.loads(
                (chosen / "fixture_config.json").read_text("utf-8")
            )
            source_types = None
            types_path = chosen / "source_types.json"
            if types_path.is_file():
                source_types = json.loads(types_path.read_text("utf-8"))
        except (OSError, ValueError):
            return {"available": False}
        version = None
        if origin == "explicit":
            metadata_path = chosen / "metadata.json"
            if metadata_path.is_file():
                try:
                    metadata = json.loads(metadata_path.read_text("utf-8"))
                except (OSError, ValueError):
                    metadata = None
                if isinstance(metadata, dict):
                    source_app = str(metadata.get("source_app") or "").strip()
                    source_version = metadata.get("source_version")
                    if (
                        source_app.casefold() == "amaran desktop"
                        and isinstance(source_version, str)
                        and source_version.strip()
                    ):
                        version = source_version.strip()
        if version is None:
            info_candidates = [
                chosen.parent.parent / "Info.plist",
                chosen.parent / "Info.plist",
                chosen / "Info.plist",
                Path("/Applications/amaran Desktop.app/Contents/Info.plist"),
                Path.home()
                / "Applications"
                / "amaran Desktop.app"
                / "Contents"
                / "Info.plist",
            ]
            for info in info_candidates:
                version = self._vendor_info_version(info)
                if version:
                    break
        return {
            "available": True,
            "origin": origin,
            "products": products,
            "descriptors": descriptors,
            "source_types": source_types,
            "version": version,
        }

    @staticmethod
    def _vendor_info_version(info: Path) -> str | None:
        """Return CFBundleShortVersionString only for the vendor app.

        A standalone bundle that embeds a catalog can have its own Info.plist
        next to Resources/catalog. That version must never be reported as the
        amaran Desktop source version.
        """
        if not info.is_file():
            return None
        try:
            with info.open("rb") as handle:
                plist = plistlib.load(handle)
        except (OSError, ValueError, plistlib.InvalidFileException):
            return None
        if plist.get("CFBundleIdentifier") != "com.sidus.amaran-desktop":
            return None
        version = plist.get("CFBundleShortVersionString")
        if isinstance(version, str) and version.strip():
            return version.strip()
        return None

    @staticmethod
    def _account_hint(source_path: Path) -> str | None:
        prefix = source_path.parent.name.split("_", 1)[0]
        return prefix if prefix.isdigit() else None

    def _load_workspaces(self, source_path: Path) -> dict[str, Any]:
        """Read the vendor's per-account workspaces.json read-only.

        Only the current account's workspace/layout is canonicalized.  The
        account key itself is never stored in the public item; the id is an
        opaque deterministic UUID.
        """
        candidates: list[Path] = []
        env = os.environ.get("AMARAN_WORKSPACES_PATH")
        if env:
            candidate = Path(env).expanduser()
            candidates.append(
                candidate / "workspaces.json" if candidate.is_dir() else candidate
            )
        for parent in list(source_path.parents)[:4]:
            candidates.append(parent / "workspaces.json")
        path = None
        seen: set[str] = set()
        for candidate in candidates:
            key = str(candidate)
            if key in seen:
                continue
            seen.add(key)
            if candidate.is_file():
                path = candidate
                break
        if path is None:
            return {"available": False, "reason": "missing"}
        try:
            document = json.loads(path.read_text("utf-8"))
        except (OSError, ValueError):
            return {"available": False, "reason": "invalid_json"}
        if not isinstance(document, dict):
            return {"available": False, "reason": "invalid_document"}

        hint = self._account_hint(source_path)
        account_key = None
        if hint and hint in document:
            account_key = hint
        elif hint:
            matches = [
                key
                for key in document
                if key == hint
                or key.startswith(hint)
                or key.endswith(hint)
                or hint.startswith(key)
            ]
            if len(matches) == 1:
                account_key = matches[0]
        if account_key is None:
            non_zero = [key for key in document if key != "0"]
            if len(non_zero) == 1:
                account_key = non_zero[0]
            elif "0" in document:
                account_key = "0"
            elif len(document) == 1:
                account_key = next(iter(document))
        if account_key is None:
            return {
                "available": True,
                "matched": False,
                "reason": "account_not_matched",
                "items": [],
            }

        payload = document.get(account_key)
        if not isinstance(payload, dict):
            return {
                "available": True,
                "matched": False,
                "reason": "invalid_account_payload",
                "items": [],
            }
        if any(
            field in payload
            for field in ("size", "layout", "free_widgets", "tool_list_widgets")
        ):
            entries = {"default": payload}
        else:
            entries = payload

        updated_at = None
        try:
            updated_at = datetime.fromtimestamp(
                path.stat().st_mtime, tz=timezone.utc
            ).replace(microsecond=0).isoformat()
        except OSError:
            pass

        items: list[dict[str, Any]] = []
        for workspace_key, body in entries.items():
            if not isinstance(body, dict):
                continue
            name = str(body.get("name") or workspace_key).strip() or "Workspace"
            if isinstance(body.get("layout"), dict):
                layout = body["layout"]
            else:
                layout = {
                    key: value
                    for key, value in body.items()
                    if key not in ("name", "uuid")
                }
            identity = "|".join(
                (
                    str(account_key),
                    str(workspace_key),
                    str(body.get("uuid") or ""),
                    name,
                )
            )
            item: dict[str, Any] = {
                "id": str(
                    uuidlib.uuid5(
                        uuidlib.NAMESPACE_URL,
                        "amaran-workspace:" + identity,
                    )
                ),
                "name": name,
                "layout": _jsonable(layout) if isinstance(layout, dict) else {},
                "lifecycle": "synced",
                "updated_at": updated_at,
            }
            if not item["layout"]:
                item["unsupported"] = ["workspace_layout_format"]
            items.append(item)
        return {
            "available": True,
            "matched": True,
            "reason": None,
            "items": items,
        }

    # ------------------------------------------------------------------
    # source parsing
    # ------------------------------------------------------------------
    def _parse_source(
        self,
        source: dict[str, Any],
        resources: dict[str, Any],
        workspaces: dict[str, Any] | None = None,
    ) -> dict[str, Any]:
        tables = source["tables"]
        warnings: list[str] = []
        skipped_tombstones = 0
        skipped_unknown_states = 0

        def active_rows(table: str) -> list[dict[str, Any]]:
            nonlocal skipped_tombstones, skipped_unknown_states
            result = []
            for row in tables.get(table, {}).get("rows", []):
                public, lifecycle = _is_public_row(row)
                if public:
                    result.append(row)
                else:
                    if lifecycle == "deleted":
                        skipped_tombstones += 1
                    else:
                        skipped_unknown_states += 1
            return result

        mesh_rows = active_rows("mesh")
        fixture_rows = active_rows("fixtures")
        group_rows = active_rows("groups")
        group_detail_rows = active_rows("group_detail")
        scene_rows = active_rows("scenes")
        scene_detail_rows = active_rows("scene_detail")
        preset_rows = active_rows("presets")
        quick_rows = active_rows("quick_shots")
        quick_detail_rows = active_rows("quickshot_detail")

        if not mesh_rows:
            raise ValueError("amaran database has no active mesh")
        mesh_row = max(
            mesh_rows,
            key=lambda row: _to_int(row.get("update_time")) or 0,
        )

        network_id = self._network_fingerprint(
            mesh_row.get("net_key") or mesh_row.get("netKey")
        )
        local_bindings = (
            self._local_binding_ids(network_id) if network_id else set()
        )
        fixture_records = [
            self._fixture_record(row, resources) for row in fixture_rows
        ]
        filtered_forgotten = 0
        if local_bindings:
            kept: list[dict[str, Any]] = []
            for record in fixture_records:
                binding_id = self._binding_id(
                    network_id,
                    record.get("mac"),
                    record.get("device_key"),
                )
                if binding_id is not None and binding_id in local_bindings:
                    filtered_forgotten += 1
                    continue
                kept.append(record)
            fixture_records = kept
        node_map = self._map_node_names(
            mesh_row,
            fixture_records,
            group_rows,
            tables.get("groups", {}).get("rows", []),
        )
        fixture_by_node = node_map["by_node"]
        order_index = node_map["order"]

        group_items = self._build_groups(
            group_rows,
            group_detail_rows,
            fixture_records,
            fixture_by_node,
            order_index,
        )
        scene_items = self._build_scenes(
            scene_rows, scene_detail_rows, fixture_by_node
        )
        preset_items = self._build_presets(preset_rows)
        quick_items = self._build_quick_actions(
            quick_rows, quick_detail_rows, fixture_by_node
        )
        workspace_items: list[dict[str, Any]] = []
        workspaces_source = "unavailable"
        workspaces_source_available = False
        if workspaces is not None and workspaces.get("matched"):
            workspace_items = list(workspaces.get("items") or [])
            workspaces_source = "json"
            workspaces_source_available = True
        else:
            if workspaces is not None and workspaces.get("available"):
                warnings.append("workspace_account_not_matched")
            elif workspaces is not None and workspaces.get("reason") in (
                "invalid_json",
                "invalid_document",
            ):
                warnings.append("workspaces_json_invalid")
            workspace_items = self._build_workspaces(tables)
            if "workspaces" in tables:
                workspaces_source = "table"
                workspaces_source_available = True

        settings_rows = [
            row
            for row in tables.get("user_settings", {}).get("rows", [])
            if row.get("key") is not None
        ]
        redacted_settings = sum(
            1
            for row in settings_rows
            if _looks_sensitive_setting(str(row.get("key", "")))
        )
        if redacted_settings:
            warnings.append("sensitive_settings_redacted_from_snapshot")
        if filtered_forgotten:
            warnings.append("local_forgotten_fixtures_filtered")

        mesh_config = self._build_mesh_config(
            mesh_row, fixture_records, fixture_by_node, group_rows, order_index
        )

        summary = {
            "ok": True,
            "source": {
                "kind": "amaran-desktop",
                "version": resources.get("version"),
            },
            "imported": {
                "fixtures": len(fixture_records),
                "groups": len(group_items),
                "scenes": len(scene_items),
                "presets": len(preset_items),
                "quick_actions": len(quick_items),
                "workspaces": len(workspace_items),
                "settings": len(settings_rows),
                "source_tables": len(tables),
                "source_rows": source["row_count"],
            },
            "capabilities": {
                "imported": bool(resources.get("available")),
                "origin": resources.get("origin"),
                "products": len(resources.get("products", []))
                if resources.get("available")
                else 0,
                "fixture_configs": len(resources.get("descriptors", {}))
                if resources.get("available")
                else 0,
            },
            "skipped": {
                "tombstones": skipped_tombstones,
                "unknown_state_rows": skipped_unknown_states,
                "forgotten_bindings": filtered_forgotten,
            },
            "redacted_settings": redacted_settings,
            "workspaces_source": workspaces_source,
            "warnings": warnings,
            "mesh": {
                "lights": len(fixture_records),
                "groupAll": mesh_config.get("groupAll"),
                "hasNetKey": bool(mesh_config.get("netKey")),
                "hasAppKey": bool(mesh_config.get("appKey")),
            },
        }

        return {
            "mesh_config": mesh_config,
            "fixture_records": fixture_records,
            "groups": group_items,
            "scenes": scene_items,
            "presets": preset_items,
            "quick_actions": quick_items,
            "workspaces": workspace_items,
            "workspaces_source_available": workspaces_source_available,
            "settings": settings_rows,
            "summary": summary,
            "source_row_count": source["row_count"],
        }

    def _fixture_record(
        self, row: dict[str, Any], resources: dict[str, Any]
    ) -> dict[str, Any]:
        raw_id = row.get("uuid") or row.get("id")
        fixture_id = _uuid_text(raw_id)
        name = str(row.get("name") or "").strip() or "Amaran fixture"
        code = str(row.get("code") or "").strip()
        if not fixture_id:
            # Deterministic fallback for non-vendor schemas, so re-imports do
            # not create a new identity for the same physical fixture.
            identity = "|".join(
                str(row.get(key) or "")
                for key in ("code", "mac_address", "node_address", "name")
            )
            fixture_id = str(
                uuidlib.uuid5(uuidlib.NAMESPACE_URL, "amaran:" + identity)
            )
        product = self._lookup_product(resources, code)
        model = product.get("name").strip() if product else _model_from_name(name)
        capabilities = self._capabilities_for(
            resources, code, str(row.get("control_hw_version") or "")
        )
        return {
            "id": fixture_id,
            "name": name,
            "code": code,
            "address": _to_int(row.get("node_address")),
            "mac": row.get("mac_address"),
            "device_key": row.get("device_key"),
            "device_uuid": row.get("device_uuid"),
            "composition_data": row.get("composition_data"),
            "fast_provision_supported": _to_bool(row.get("fast_provision_supported")),
            "control_hw_version": row.get("control_hw_version"),
            "control_software_version": row.get("control_software_version"),
            "driver_hardware_version": row.get("driver_hardware_version"),
            "driver_software_version": row.get("driver_software_version"),
            "ble_software_version": row.get("ble_software_version"),
            "ble_hardware_version": row.get("ble_hardware_version"),
            "update_time": row.get("update_time"),
            "raw": row,
            "model": model,
            "capabilities": capabilities,
            "lifecycle": _is_public_row(row)[1],
            "node_name": None,
        }

    @staticmethod
    def _lookup_product(
        resources: dict[str, Any], code: str
    ) -> dict[str, Any] | None:
        if not resources.get("available") or not code:
            return None
        target = code.strip().lower()
        for product in resources.get("products", []):
            if not isinstance(product, dict):
                continue
            if str(product.get("hex") or "").strip().lower() == target:
                return product
        return None

    def _stored_catalog(self) -> dict[str, Any] | None:
        with self._lock:
            conn = self._connection()
            meta = {
                row[0]: row[1] for row in conn.execute("SELECT key, value FROM catalog")
            }
        if "product_catalog" not in meta or "fixture_catalog" not in meta:
            return None
        return {
            "available": True,
            "origin": "stored",
            "products": _json_loads(meta.get("product_catalog"), []),
            "descriptors": _json_loads(meta.get("fixture_catalog"), {}),
            "source_types": _json_loads(meta.get("source_types"), None),
            "version": _json_loads(meta.get("source_version"), None),
        }

    @staticmethod
    def _catalog_score(resources: dict[str, Any]) -> tuple[int, int]:
        products = resources.get("products")
        descriptors = resources.get("descriptors")
        return (
            len(descriptors) if isinstance(descriptors, dict) else 0,
            len(products) if isinstance(products, list) else 0,
        )

    @staticmethod
    def _hardware_version_key(value: Any) -> tuple[int, ...]:
        """Order fixture_config hardware suffixes numerically (1.0 < 1.1 < 2.0)."""

        return tuple(int(part) for part in re.findall(r"\d+", str(value)))

    def _capabilities_for(
        self, resources: dict[str, Any], code: str, hardware: str
    ) -> dict[str, Any]:
        if not resources.get("available"):
            return self._unknown_capabilities("no_catalog")
        if not code:
            return self._unknown_capabilities("no_code")

        descriptors = resources.get("descriptors")
        if not isinstance(descriptors, dict):
            return self._unknown_capabilities("no_descriptor")
        prefix = f"fixture_{code}_".lower()
        exact = f"fixture_{code}_{hardware}".lower()
        descriptor = None
        hardware_fallback = False

        for key, value in descriptors.items():
            if key.lower() == exact and isinstance(value, dict):
                descriptor = value
                break

        if descriptor is None:
            candidates: list[tuple[tuple[int, ...], str, dict[str, Any]]] = []
            for key, value in descriptors.items():
                if not key.lower().startswith(prefix) or not isinstance(value, dict):
                    continue
                suffix = key[len(prefix) :]
                candidates.append((self._hardware_version_key(suffix), key, value))
            if candidates:
                # The installed 1.0.41 app falls back to the lowest
                # hardware descriptor for a known product code. It does not
                # treat an unknown hardware revision as capability-unknown.
                candidates.sort(key=lambda item: (item[0], item[1].lower()))
                descriptor = candidates[0][2]
                hardware_fallback = True

        if isinstance(descriptor, dict):
            return self._capabilities_from_descriptor(
                descriptor, hardware_fallback=hardware_fallback
            )

        product = self._lookup_product(resources, code)
        if product is not None and str(product.get("attr_tag") or "").strip().lower() == "fixture":
            # The vendor's fixture_config has no row for this product. Its
            # NodeConfigService uses NodeConfig.default() rather than excluding
            # the fixture. Return that permissive vendor default, explicitly
            # marked so callers do not present it as descriptor-backed truth.
            return self._vendor_default_capabilities(product)

        return self._unknown_capabilities("no_descriptor")

    @staticmethod
    def _unknown_capabilities(reason: str) -> dict[str, Any]:
        return {
            "known": False,
            "reason": reason,
            "source": None,
            "descriptor_missing": False,
            "hardware_fallback": False,
            "vendor_default": False,
            "product": None,
            "hardware_version": None,
            "modes": None,
            "brightness": None,
            "cct": None,
            "cct_raw": None,
            "gm": None,
            "gm_support": None,
            "gm_raw": None,
            "fan": None,
            "boost": None,
            "advanced_hsi": None,
            "advanced_hsi_support": None,
            "adv_hsi_support": None,
            "gm_v2": None,
            "gm_v2_support": None,
            "gm_v2_version": None,
            "rgb": None,
            "hsi": None,
            "effects": None,
            "pixels": None,
            "pixel_num": None,
            "pixel_flags": None,
            "partition": None,
        }

    @staticmethod
    def _cct_kelvin(cct_min: int | None, cct_max: int | None) -> dict[str, int] | None:
        """Convert raw fixture_config CCT (hundreds) once, never defaults twice."""

        if cct_min is None or cct_max is None or cct_min <= 0 or cct_max <= cct_min:
            return None
        if cct_max < 1000:
            # Raw fixture_config stores 27 for 2700 K.
            return {"min": cct_min * 100, "max": cct_max * 100}
        # Already in Kelvin (NodeConfig default is 2000..10000).
        return {"min": cct_min, "max": cct_max}

    def _capabilities_from_descriptor(
        self, descriptor: dict[str, Any], *, hardware_fallback: bool = False
    ) -> dict[str, Any]:
        def flag(key: str) -> bool:
            return str(descriptor.get(key, "0")).strip().lower() in (
                "1",
                "true",
                "yes",
            )

        # Exact NodeConfigService predicates: advanced HSI and boost are
        # flag-only; GM v2 is version-only. The GM-v2 predicate treats an
        # absent/"0" version as false, but "0.0" and any real vendor version
        # string as true (verified against the compiled service). Do not
        # require a version for the flag-based features or a flag for the
        # version-based one.
        advanced_hsi = flag("adv_hsi_support")
        gm_v2_version = descriptor.get("gm_v2_version")
        gm_v2_text = str(gm_v2_version).strip() if gm_v2_version is not None else ""
        gm_v2 = bool(gm_v2_text) and gm_v2_text != "0"
        boost = flag("boost_mode_support")

        modes = ["power", "brightness"]
        if flag("cct_support"):
            modes.append("cct")
        if flag("hsi_support"):
            modes.append("hsi")
        if flag("rgb_support"):
            modes.append("rgb")
        if flag("fan_support"):
            modes.append("fan")
        if boost:
            modes.append("boost")
        effect_keys = [
            key
            for key in descriptor
            if key.startswith(("systemfx_", "pixelfx_", "manualfx_", "programfx_"))
        ]
        effects: list[str] = []
        for key in effect_keys:
            if not flag(key):
                continue
            if key.startswith("systemfx_"):
                suffix = key[len("systemfx_") :]
                suffix = re.sub(r"_\d+$", "", suffix)
                mapped = _EFFECT_NAME_MAP.get(suffix)
                if mapped and mapped not in effects:
                    effects.append(mapped)
            elif key == "pixelfx_one_pixel_chase":
                effects.append("one_pixel_chase")
            elif key == "pixelfx_two_pixel_chase":
                effects.append("two_pixel_chase")
            elif key == "pixelfx_three_pixel_chase":
                effects.append("three_pixel_chase")
            elif key == "pixelfx_pixel_fire":
                effects.append("pixel_fire")
            elif key == "pixelfx_color_cycle":
                effects.append("color_cycle")
            elif key == "pixelfx_color_fade":
                effects.append("color_fade")
            elif key == "pixelfx_rainbow":
                effects.append("rainbow")
        if any(
            flag(key)
            for key in (
                "manualfx_support",
                "programfx_support",
                "musicfx_support",
                "pickerfx_support",
                "pixelfx_support",
                "magic_pixelfx_support",
            )
        ) or effects:
            modes.append("effect")

        cct_min = _to_int(descriptor.get("product_cct_min"))
        cct_max = _to_int(descriptor.get("product_cct_max"))
        cct = self._cct_kelvin(cct_min, cct_max) if flag("cct_support") else None

        # Legacy CCT GM uses raw 0..20 with 10 neutral. Telink encodes
        # canonical -10..+10 as raw+10, and getCurrentMenu decodes
        # raw-10; therefore an exact 0..20 descriptor range is proven
        # canonical -10..+10. Any other descriptor range stays unknown.
        gm_support = flag("gm_support")
        gm_min_raw = descriptor.get("gm_min")
        gm_max_raw = descriptor.get("gm_max")
        gm_min = _to_int(gm_min_raw)
        gm_max = _to_int(gm_max_raw)
        gm = None
        gm_units = "vendor-fixture-config-unverified"
        if gm_support and gm_min == 0 and gm_max == 20:
            gm = {"min": -10, "max": 10}
            gm_units = "legacy-raw-0..20-to-canonical--10..10"
        gm_raw = {
            "support": gm_support,
            "min": gm_min_raw,
            "max": gm_max_raw,
            "units": gm_units,
        }

        pixels = _to_int(descriptor.get("pixel_num"))
        pixel_flags = {
            key: descriptor.get(key)
            for key in descriptor
            if key.startswith(("pixelfx_", "magic_pixelfx_"))
        }
        partition_keys = (
            "partition_support",
            "partition_support_version",
            "partition_pixel_x1",
            "partition_pixel_y1",
            "partition_pixel_x2",
            "partition_pixel_y2",
            "partition_pixel_xy",
            "multi_partition_support",
            "multi_partition_support_version",
            "partition_v2_support",
            "partition_v2_location_support",
        )
        partition = {key: descriptor.get(key) for key in partition_keys if key in descriptor}

        return {
            "known": True,
            "reason": None,
            "source": "amaran-desktop-fixture-config",
            "descriptor_missing": False,
            "hardware_fallback": hardware_fallback,
            "vendor_default": False,
            "product": str(descriptor.get("name") or "").strip() or None,
            "hardware_version": str(
                descriptor.get("hardware_version") or ""
            ).strip()
            or None,
            "modes": sorted(set(modes)),
            "brightness": None,
            "cct": cct,
            "cct_raw": {
                "min": cct_min,
                "max": cct_max,
                "units": "hundreds-kelvin" if cct_max is not None and cct_max < 1000 else "kelvin",
            },
            "gm": gm,
            "gm_support": gm_support,
            "gm_raw": gm_raw,
            "fan": flag("fan_support"),
            "boost": boost,
            "advanced_hsi": advanced_hsi,
            "advanced_hsi_support": advanced_hsi,
            "adv_hsi_support": advanced_hsi,
            "gm_v2": gm_v2,
            "gm_v2_support": gm_v2,
            "gm_v2_version": descriptor.get("gm_v2_version"),
            "rgb": flag("rgb_support"),
            "hsi": flag("hsi_support"),
            "effects": effects,
            "pixels": pixels,
            "pixel_num": descriptor.get("pixel_num"),
            "pixel_flags": pixel_flags,
            "partition": partition,
            # Keep generation-specific support, including explicit false values.
            # The friendly effect list alone cannot distinguish TV from TV2/TV3.
            **{key: flag(key) for key in descriptor if key.startswith(("systemfx_", "pixelfx_"))},
        }

    def _vendor_default_capabilities(self, product: dict[str, Any]) -> dict[str, Any]:
        """NodeConfig.default() fallback for a known fixture product.

        The installed app does not exclude descriptor-less fixture products; it
        returns NodeConfig.default(). The default is permissive, but it is not
        descriptor proof. Versioned advanced features stay false, public GM
        units stay unknown, and pixel geometry is not advertised.
        """

        # NodeConfig.default() is already in Kelvin. Do not multiply it as if
        # these were raw FixtureConfig hundreds-of-Kelvin values.
        cct = {"min": 2000, "max": 10000}
        effects = [
            "paparazzi",
            "fireworks",
            "fault_bulb",
            "lightning",
            "tv",
            "pulsing",
            "strobe",
            "explosion",
            "party_lights",
            "club_lights",
            "candle",
            "fire",
            "welding",
            "cop_car",
            "color_chase",
        ]
        # NodeConfig.default() declares every system effect family. Keep those
        # raw generation flags so the planner can decide which methods are
        # displayable; do not claim any pixel geometry here.
        systemfx = (
            "systemfx_paparazzi",
            "systemfx_fireworks",
            "systemfx_faulty_bulb",
            "systemfx_lightning",
            "systemfx_tv",
            "systemfx_pulsing",
            "systemfx_strobe",
            "systemfx_explosion",
            "systemfx_party_lights",
            "systemfx_club_lights",
            "systemfx_candle",
            "systemfx_fire",
            "systemfx_welding",
            "systemfx_cop_car",
            "systemfx_color_chase",
            "systemfx_lightning_2",
            "systemfx_tv_2",
            "systemfx_faulty_bulb_2",
            "systemfx_pulsing_2",
            "systemfx_strobe_2",
            "systemfx_explosion_2",
            "systemfx_fire_2",
            "systemfx_cop_car_2",
            "systemfx_welding_2",
            "systemfx_paparazzi_2",
            "systemfx_lightning_3",
            "systemfx_tv_3",
            "systemfx_faulty_bulb_3",
            "systemfx_pulsing_3",
            "systemfx_fireworks_2",
            "systemfx_fire_3",
            "systemfx_cop_car_3",
            "systemfx_party_lights_2",
        )
        return {
            "known": True,
            "reason": "descriptor_missing",
            "source": "amaran-desktop-node-config-default",
            "descriptor_missing": True,
            "hardware_fallback": False,
            "vendor_default": True,
            "product": str(product.get("name") or "").strip() or None,
            "hardware_version": None,
            "modes": ["power", "brightness", "cct", "hsi", "rgb", "fan", "effect"],
            "brightness": None,
            "cct": cct,
            "cct_raw": {"min": 2000, "max": 10000, "units": "kelvin"},
            "gm": None,
            "gm_support": True,
            "gm_raw": {
                "support": True,
                "min": 0,
                "max": 200,
                "units": "vendor-node-config-default-unverified",
            },
            "fan": True,
            "boost": False,
            "advanced_hsi": False,
            "advanced_hsi_support": False,
            "adv_hsi_support": False,
            "gm_v2": False,
            "gm_v2_support": False,
            "gm_v2_version": None,
            "rgb": True,
            "hsi": True,
            "effects": effects,
            "pixels": 0,
            "pixel_num": "0",
            "pixel_flags": {},
            "partition": {
                "partition_support": False,
                "multi_partition_support": False,
                "partition_v2_support": False,
                "partition_v2_location_support": False,
                "partition_pixel_x1": 0,
                "partition_pixel_y1": 0,
                "partition_pixel_x2": 0,
                "partition_pixel_y2": 0,
            },
            **{key: True for key in systemfx},
        }

    # ------------------------------------------------------------------
    # node-name mapping
    # ------------------------------------------------------------------
    def _map_node_names(
        self,
        mesh_row: dict[str, Any],
        fixtures: list[dict[str, Any]],
        group_rows: list[dict[str, Any]],
        all_group_rows: list[dict[str, Any]] | None = None,
    ) -> dict[str, Any]:
        entries = [
            item.strip()
            for item in str(mesh_row.get("fixtures_ordered_list") or "").split(",")
            if item.strip()
        ]
        group_uuids = {
            (_uuid_text(row.get("uuid")) or "").replace("-", "").lower()
            for row in (all_group_rows or group_rows)
        }
        group_uuids.discard("")
        fixture_entries = [
            entry
            for entry in entries
            if entry.replace("-", "").lower() not in group_uuids
        ]
        by_node: dict[str, dict[str, Any]] = {}
        assigned: dict[str, str] = {}
        used_entries: set[str] = set()

        def mac_tail(fixture: dict[str, Any]) -> str:
            mac = str(fixture.get("mac") or "").replace(":", "").replace("-", "")
            return mac[-6:].lower()

        # Pass 1: code prefix + MAC tail.
        for fixture in fixtures:
            code = str(fixture.get("code") or "").lower()
            tail = mac_tail(fixture)
            candidates = [
                entry
                for entry in fixture_entries
                if entry not in used_entries
                and entry.split("-", 1)[0].lower() == code
                and entry.split("-", 1)[-1].lower() == tail
            ]
            if len(candidates) == 1:
                entry = candidates[0]
                used_entries.add(entry)
                assigned[fixture["id"]] = entry
                fixture["node_name"] = entry
                by_node[entry] = fixture

        # Pass 2: unique code prefix.
        for fixture in fixtures:
            if fixture["id"] in assigned:
                continue
            code = str(fixture.get("code") or "").lower()
            candidates = [
                entry
                for entry in fixture_entries
                if entry not in used_entries and entry.split("-", 1)[0].lower() == code
            ]
            if len(candidates) == 1:
                entry = candidates[0]
                used_entries.add(entry)
                assigned[fixture["id"]] = entry
                fixture["node_name"] = entry
                by_node[entry] = fixture

        # Pass 3: the vendor list is ordered by fixture UUID. Only use the
        # positional fallback when the counts line up exactly.
        remaining_fixtures = sorted(
            (f for f in fixtures if f["id"] not in assigned),
            key=lambda f: f["id"].lower(),
        )
        remaining_entries = [e for e in fixture_entries if e not in used_entries]
        if len(remaining_fixtures) == len(remaining_entries):
            for fixture, entry in zip(remaining_fixtures, remaining_entries):
                used_entries.add(entry)
                assigned[fixture["id"]] = entry
                fixture["node_name"] = entry
                by_node[entry] = fixture

        for entry, fixture in list(by_node.items()):
            by_node.setdefault(entry.lower(), fixture)

        order = {entry: index for index, entry in enumerate(fixture_entries)}
        return {"by_node": by_node, "order": order}

    # ------------------------------------------------------------------
    # collection builders
    # ------------------------------------------------------------------
    def _fixture_order(
        self, fixture: dict[str, Any], order: dict[str, int]
    ) -> tuple[int, int, str]:
        node = fixture.get("node_name")
        position = order.get(node) if node else None
        if position is None:
            position = 10**6
        address = fixture.get("address")
        if address is None:
            address = 0xFFFF
        return (position, address, fixture["id"])

    def _build_groups(
        self,
        group_rows: list[dict[str, Any]],
        detail_rows: list[dict[str, Any]],
        fixtures: list[dict[str, Any]],
        by_node: dict[str, dict[str, Any]],
        order_index: dict[str, int],
    ) -> list[dict[str, Any]]:
        fixture_order = {
            fixture["id"]: self._fixture_order(fixture, order_index)
            for fixture in fixtures
        }
        all_ids = [fixture["id"] for fixture in fixtures]
        details_by_group: dict[str, list[dict[str, Any]]] = {}
        for row in detail_rows:
            gid = (_uuid_text(row.get("group_uuid")) or "").lower()
            if gid:
                details_by_group.setdefault(gid, []).append(row)

        items: list[dict[str, Any]] = []
        for row in group_rows:
            gid = _uuid_text(row.get("uuid"))
            if not gid:
                continue
            name = str(row.get("name") or "").strip()
            address = _to_int(row.get("node_address"))
            is_all = name.lower() == "all" or address == 0xC000
            fixture_ids: list[str] = []
            unresolved = 0
            for detail in details_by_group.get(gid.lower(), []):
                node = str(detail.get("node_name") or "").strip()
                fixture = by_node.get(node)
                if fixture is None:
                    unresolved += 1
                elif fixture["id"] not in fixture_ids:
                    fixture_ids.append(fixture["id"])
            if is_all and not fixture_ids:
                fixture_ids = list(all_ids)
            fixture_ids.sort(key=lambda fid: fixture_order.get(fid, (10**6, 0xFFFF, fid)))
            item: dict[str, Any] = {
                "id": gid,
                "name": name,
                "fixture_ids": fixture_ids,
                "type": _to_int(row.get("type")),
                "address": address,
                "is_all": is_all,
                "lifecycle": _is_public_row(row)[1],
                "updated_at": _iso_from_millis(row.get("update_time")),
            }
            scene_id = _uuid_text(row.get("scene_uuid"))
            if scene_id:
                item["scene_id"] = scene_id
            if unresolved:
                item["warnings"] = ["unresolved_fixture_members"]
                item["unresolved_fixture_members"] = unresolved
            items.append(item)
        return items

    def _build_scenes(
        self,
        scene_rows: list[dict[str, Any]],
        detail_rows: list[dict[str, Any]],
        by_node: dict[str, dict[str, Any]],
    ) -> list[dict[str, Any]]:
        details_by_scene: dict[str, list[dict[str, Any]]] = {}
        for row in detail_rows:
            sid = (_uuid_text(row.get("scene_uuid")) or "").lower()
            if sid:
                details_by_scene.setdefault(sid, []).append(row)
        items: list[dict[str, Any]] = []
        for row in scene_rows:
            sid = _uuid_text(row.get("uuid"))
            if not sid:
                continue
            name = str(row.get("name") or "").strip()
            fixture_ids: list[str] = []
            unresolved_nodes: set[str] = set()
            # The vendor stores display order in scenes.fixtures_ordered_list
            # and membership rows in scene_detail.  They can differ on older
            # databases, so take the union without inventing any member.
            for entry in str(row.get("fixtures_ordered_list") or "").split(","):
                node = entry.strip()
                if not node:
                    continue
                fixture = by_node.get(node)
                if fixture is None:
                    unresolved_nodes.add(node)
                elif fixture["id"] not in fixture_ids:
                    fixture_ids.append(fixture["id"])
            for detail in details_by_scene.get(sid.lower(), []):
                node = str(detail.get("node_name") or "").strip()
                fixture = by_node.get(node)
                if fixture is None:
                    unresolved_nodes.add(node)
                elif fixture["id"] not in fixture_ids:
                    fixture_ids.append(fixture["id"])
            unresolved = len(unresolved_nodes)
            item: dict[str, Any] = {
                "id": sid,
                "name": name,
                "fixture_ids": fixture_ids,
                "lifecycle": _is_public_row(row)[1],
                "updated_at": _iso_from_millis(row.get("update_time")),
            }
            if unresolved:
                item["warnings"] = ["unresolved_fixture_members"]
                item["unresolved_fixture_members"] = unresolved
            items.append(item)
        return items

    def _build_presets(self, rows: list[dict[str, Any]]) -> list[dict[str, Any]]:
        items: list[dict[str, Any]] = []
        for row in rows:
            pid = _uuid_text(row.get("id") or row.get("uuid"))
            if not pid:
                continue
            control, complete, unsupported = _control_from_parameters(
                row.get("data"), light_mode=_to_int(row.get("type"))
            )
            item: dict[str, Any] = {
                "id": pid,
                "name": str(row.get("name") or "").strip(),
                "category": _to_int(row.get("category")),
                "type": _to_int(row.get("type")),
                "control": control,
                "control_complete": complete,
                "lifecycle": _is_public_row(row)[1],
                "updated_at": _iso_from_millis(row.get("update_time")),
            }
            if unsupported:
                item["unsupported"] = unsupported
            items.append(item)
        return items

    def _build_quick_actions(
        self,
        quick_rows: list[dict[str, Any]],
        detail_rows: list[dict[str, Any]],
        by_node: dict[str, dict[str, Any]],
    ) -> list[dict[str, Any]]:
        details_by_quick: dict[str, list[dict[str, Any]]] = {}
        for row in detail_rows:
            qid = (_uuid_text(row.get("quick_shot_id")) or "").lower()
            if qid:
                details_by_quick.setdefault(qid, []).append(row)
        items: list[dict[str, Any]] = []
        for row in quick_rows:
            qid = _uuid_text(row.get("uuid"))
            if not qid:
                continue
            controls: list[dict[str, Any]] = []
            unresolved = 0
            unsupported = 0
            order_map: dict[str, int] = {}
            for position, entry in enumerate(
                str(row.get("fixtures_ordered_list") or "").split(",")
            ):
                node = entry.strip()
                if node:
                    order_map.setdefault(node, position)
            details = list(enumerate(details_by_quick.get(qid.lower(), [])))
            details.sort(
                key=lambda pair: (
                    order_map.get(
                        str(pair[1].get("node_name") or "").strip(), 10**6
                    ),
                    pair[0],
                )
            )
            for _, detail in details:
                node = str(detail.get("node_name") or "").strip()
                fixture = by_node.get(node)
                if fixture is None:
                    unresolved += 1
                    continue
                control, complete, _missing = _control_from_parameters(
                    detail.get("parameters"),
                    light_mode=_to_int(detail.get("light_mode")),
                )
                if not complete:
                    unsupported += 1
                entry = {"target": fixture["id"]}
                entry.update(control)
                controls.append(entry)
            item: dict[str, Any] = {
                "id": qid,
                "name": str(row.get("name") or "").strip(),
                "controls": controls,
                "lifecycle": _is_public_row(row)[1],
                "updated_at": _iso_from_millis(row.get("update_time")),
            }
            scene_id = _uuid_text(row.get("scene_id"))
            if scene_id:
                item["scene_id"] = scene_id
            shortcut = row.get("shortcut") or row.get("keybinding")
            if shortcut:
                item["shortcut"] = shortcut
            if unresolved:
                item["unresolved_controls"] = unresolved
            if unsupported:
                item["unsupported_controls"] = unsupported
            if unresolved or unsupported:
                item["warnings"] = ["some_controls_could_not_be_mapped"]
            items.append(item)
        return items

    def _build_workspaces(
        self, tables: dict[str, dict[str, Any]]
    ) -> list[dict[str, Any]]:
        table = tables.get("workspaces")
        if not table:
            return []
        items: list[dict[str, Any]] = []
        for row in table.get("rows", []):
            public, lifecycle = _is_public_row(row)
            if not public:
                continue
            wid = _uuid_text(row.get("uuid") or row.get("id"))
            if not wid:
                continue
            layout_raw = row.get("layout") or row.get("data")
            layout = (
                _json_loads(layout_raw, None)
                if isinstance(layout_raw, str)
                else layout_raw
            )
            item: dict[str, Any] = {
                "id": wid,
                "name": str(row.get("name") or "").strip(),
                "lifecycle": lifecycle,
                "updated_at": _iso_from_millis(row.get("update_time")),
            }
            if isinstance(layout, dict):
                item["layout"] = layout
            else:
                item["layout"] = {}
                item["unsupported"] = ["workspace_layout_format"]
            items.append(item)
        return items

    # ------------------------------------------------------------------
    # private mesh config builder
    # ------------------------------------------------------------------
    def _build_mesh_config(
        self,
        mesh_row: dict[str, Any],
        fixtures: list[dict[str, Any]],
        by_node: dict[str, dict[str, Any]],
        group_rows: list[dict[str, Any]],
        order: dict[str, int],
    ) -> dict[str, Any]:
        group_all = None
        for row in group_rows:
            name = str(row.get("name") or "").strip().lower()
            if name == "all":
                group_all = _to_int(row.get("node_address"))
                break
        if group_all is None:
            group_all = 0xC000

        fixtures_sorted = sorted(
            fixtures, key=lambda fixture: self._fixture_order(fixture, order)
        )
        used_keys: set[str] = set()
        lights: list[dict[str, Any]] = []
        for position, fixture in enumerate(fixtures_sorted):
            key = _unique_key(_slug(fixture["name"]), used_keys)
            fixture["key"] = key
            fixture["_public_order"] = position
            lights.append(
                {
                    "key": key,
                    "id": fixture["id"],
                    "name": fixture["name"],
                    "mac": fixture.get("mac"),
                    "address": fixture.get("address"),
                    "code": fixture.get("code"),
                    "deviceKey": fixture.get("device_key"),
                    "deviceUUID": fixture.get("device_uuid"),
                    "compositionData": fixture.get("composition_data"),
                    "fastProvisionSupported": fixture.get(
                        "fast_provision_supported"
                    ),
                    "controlHwVersion": fixture.get("control_hw_version"),
                    "controlSoftwareVersion": fixture.get(
                        "control_software_version"
                    ),
                    "driverHardwareVersion": fixture.get("driver_hardware_version"),
                    "driverSoftwareVersion": fixture.get(
                        "driver_software_version"
                    ),
                    "bleSoftwareVersion": fixture.get("ble_software_version"),
                    "bleHardwareVersion": fixture.get("ble_hardware_version"),
                    "nodeName": fixture.get("node_name"),
                    "model": fixture.get("model"),
                    "capabilities": fixture.get("capabilities"),
                    "updateTime": fixture.get("update_time"),
                }
            )
        return {
            "netKey": mesh_row.get("net_key"),
            "appKey": mesh_row.get("app_key"),
            "groupAll": group_all,
            "broadcastAll": True,
            "meshUUID": _uuid_text(mesh_row.get("uuid")),
            "fixturesOrderedList": mesh_row.get("fixtures_ordered_list"),
            "scenesOrderedList": mesh_row.get("scenes_ordered_list"),
            "updateTime": mesh_row.get("update_time"),
            "lights": lights,
        }

    # ------------------------------------------------------------------
    # import write
    # ------------------------------------------------------------------
    def _prepare_import_preservation(
        self, conn: sqlite3.Connection, parsed: dict[str, Any]
    ) -> dict[str, Any]:
        """Return vendor rows to insert and a mesh merge that keeps SDK fixtures."""
        existing_rows = conn.execute(
            """
            SELECT id, key, name, address, model, capabilities, state,
                   node_name, source_uuid, lifecycle, updated_at, raw
            FROM fixtures ORDER BY rowid
            """
        ).fetchall()
        existing_states = {str(row[0]): row[6] for row in existing_rows}
        mesh_row = conn.execute(
            "SELECT config FROM mesh WHERE singleton = 1"
        ).fetchone()
        existing_mesh = _json_loads(mesh_row[0], {}) if mesh_row else {}
        if not isinstance(existing_mesh, dict):
            existing_mesh = {}
        vendor_mesh = parsed["mesh_config"]
        if not isinstance(vendor_mesh, dict):
            vendor_mesh = {}

        existing_net = _normalize_hex_optional(
            existing_mesh.get("netKey") or existing_mesh.get("net_key"),
            16,
            "stored netKey",
        )
        existing_app = _normalize_hex_optional(
            existing_mesh.get("appKey") or existing_mesh.get("app_key"),
            16,
            "stored appKey",
        )
        vendor_net = _normalize_hex_optional(
            vendor_mesh.get("netKey") or vendor_mesh.get("net_key"),
            16,
            "vendor netKey",
        )
        vendor_app = _normalize_hex_optional(
            vendor_mesh.get("appKey") or vendor_mesh.get("app_key"),
            16,
            "vendor appKey",
        )
        network_compatible = (
            (existing_net is not None or existing_app is not None)
            and (existing_net is None or vendor_net is None or existing_net == vendor_net)
            and (existing_app is None or vendor_app is None or existing_app == vendor_app)
        )

        vendor_ids = {str(fixture["id"]) for fixture in parsed["fixture_records"]}
        vendor_uuids: set[str] = set()
        vendor_macs: set[str] = set()
        vendor_addresses: set[int] = set()
        for fixture in parsed["fixture_records"]:
            uuid_value = _normalize_hex_optional(
                fixture.get("device_uuid"), 16, "deviceUUID"
            )
            mac_value = _normalize_hex_optional(fixture.get("mac"), 6, "mac")
            if uuid_value:
                vendor_uuids.add(uuid_value)
            if mac_value:
                vendor_macs.add(mac_value)
            address = fixture.get("address")
            if isinstance(address, int) and not isinstance(address, bool):
                vendor_addresses.add(address)

        preserved: list[dict[str, Any]] = []
        if network_compatible:
            for row in existing_rows:
                raw = _json_loads(row[11], {})
                if not _is_sdk_owned_fixture(raw):
                    continue
                raw = dict(raw)
                raw["fixture_origin"] = "sdk"
                fixture_id = str(row[0])
                address = row[3]
                uuid_value = _normalize_hex_optional(
                    raw.get("device_uuid") or raw.get("deviceUUID"),
                    16,
                    "deviceUUID",
                )
                mac_value = _normalize_hex_optional(
                    raw.get("mac_address") or raw.get("mac") or raw.get("macAddress"),
                    6,
                    "mac",
                )
                if fixture_id in vendor_ids:
                    continue
                if address in vendor_addresses:
                    continue
                if uuid_value and uuid_value in vendor_uuids:
                    continue
                if mac_value and mac_value in vendor_macs:
                    continue
                preserved.append(
                    {
                        "id": fixture_id,
                        "key": str(row[1]),
                        "name": str(row[2]),
                        "address": row[3],
                        "model": row[4],
                        "capabilities": row[5],
                        "state": row[6],
                        "node_name": row[7],
                        "source_uuid": row[8],
                        "lifecycle": row[9],
                        "updated_at": row[10],
                        "raw": raw,
                        "light": None,
                    }
                )

        existing_lights_raw = existing_mesh.get("lights")
        existing_lights = (
            [dict(light) for light in existing_lights_raw if isinstance(light, dict)]
            if isinstance(existing_lights_raw, list)
            else []
        )
        existing_lights_by_id: dict[str, dict[str, Any]] = {}
        for light in existing_lights:
            light_id = light.get("id")
            if isinstance(light_id, str) and light_id:
                existing_lights_by_id.setdefault(light_id, light)

        vendor_lights_raw = vendor_mesh.get("lights")
        vendor_lights = (
            list(vendor_lights_raw) if isinstance(vendor_lights_raw, list) else []
        )
        used_keys = {
            str(fixture["key"]) for fixture in parsed["fixture_records"] if fixture.get("key")
        }
        for light in vendor_lights:
            if isinstance(light, dict) and isinstance(light.get("key"), str):
                used_keys.add(light["key"])

        for record in preserved:
            base_key = record["key"] or _slug(record["name"])
            if base_key in used_keys:
                # A vendor fixture or another preserved fixture won the key.
                base_key = _unique_key(_slug(record["name"]), used_keys)
            else:
                used_keys.add(base_key)
            record["key"] = base_key
            key = base_key
            light = existing_lights_by_id.get(record["id"])
            if isinstance(light, dict):
                light = dict(light)
                light["id"] = record["id"]
                light["key"] = key
            else:
                raw = record["raw"]
                light = {
                    "key": key,
                    "id": record["id"],
                    "name": record["name"],
                    "mac": raw.get("mac_address") or raw.get("mac"),
                    "address": record["address"],
                    "code": raw.get("code"),
                    "deviceKey": raw.get("device_key") or raw.get("deviceKey"),
                    "deviceUUID": raw.get("device_uuid") or raw.get("deviceUUID"),
                    "compositionData": raw.get("composition_data")
                    or raw.get("compositionData"),
                    "fastProvisionSupported": _to_bool(
                        raw.get("fast_provision_supported")
                        if "fast_provision_supported" in raw
                        else raw.get("fastProvisionSupported")
                    ),
                    "controlHwVersion": raw.get("control_hw_version"),
                    "controlSoftwareVersion": raw.get("control_software_version"),
                    "driverHardwareVersion": raw.get("driver_hardware_version"),
                    "driverSoftwareVersion": raw.get("driver_software_version"),
                    "bleSoftwareVersion": raw.get("ble_software_version"),
                    "bleHardwareVersion": raw.get("ble_hardware_version"),
                    "nodeName": record["node_name"],
                    "model": record["model"],
                    "capabilities": _json_loads(record["capabilities"], {}) or {},
                    "source": "sdk-provision",
                }
            record["light"] = light

        final_mesh = dict(vendor_mesh)
        if network_compatible:
            if isinstance(existing_mesh.get("nextAddress"), int):
                final_mesh["nextAddress"] = max(2, existing_mesh["nextAddress"])
            existing_broadcast = existing_mesh.get("broadcastAll")
            if existing_broadcast is None:
                existing_broadcast = existing_mesh.get("broadcast_all")
            if existing_broadcast is False:
                final_mesh["broadcastAll"] = False
            if existing_net is not None:
                final_mesh["netKey"] = (
                    existing_mesh.get("netKey") or final_mesh.get("netKey")
                )
            if existing_app is not None:
                final_mesh["appKey"] = (
                    existing_mesh.get("appKey") or final_mesh.get("appKey")
                )
            for field, alternate in (
                ("ivIndex", "iv_index"),
                ("sequenceNumber", "sequence_number"),
            ):
                existing_value = _to_int(
                    existing_mesh.get(field, existing_mesh.get(alternate))
                )
                vendor_value = _to_int(
                    final_mesh.get(field, final_mesh.get(alternate))
                )
                if existing_value is not None:
                    final_mesh[field] = (
                        existing_value
                        if vendor_value is None
                        else max(existing_value, vendor_value)
                    )
            if not final_mesh.get("meshUUID") and existing_mesh.get("meshUUID"):
                final_mesh["meshUUID"] = existing_mesh["meshUUID"]
            merged_lights = list(vendor_lights)
            light_ids = {
                str(light.get("id"))
                for light in merged_lights
                if isinstance(light, dict) and light.get("id")
            }
            for record in preserved:
                if record["id"] in light_ids:
                    continue
                merged_lights.append(record["light"])
                light_ids.add(record["id"])
            final_mesh["lights"] = merged_lights
        else:
            # A different vendor network owns the store now; old-network SDK
            # fixtures and credentials must not leak into it.
            preserved = []

        return {
            "existing_states": existing_states,
            "preserved_rows": preserved,
            "preserved_ids": [record["id"] for record in preserved],
            "mesh": final_mesh,
            "network_preserved": network_compatible
            and (existing_net is not None or existing_app is not None),
        }

    def _write_import(
        self,
        conn: sqlite3.Connection,
        source: dict[str, Any],
        parsed: dict[str, Any],
        resources: dict[str, Any],
    ) -> None:
        now = _now()
        preservation = self._prepare_import_preservation(conn, parsed)
        existing_states = preservation["existing_states"]
        preserved_rows = preservation["preserved_rows"]
        final_mesh = preservation["mesh"]
        # Local renames are deliberately not overwritten by a later desktop
        # import. Keep the marker on the imported row for future re-imports.
        local_names: dict[str, str] = {}
        local_keys: dict[str, str] = {}
        for fixture_id, fixture_key, raw_text in conn.execute(
            "SELECT id, key, raw FROM fixtures"
        ):
            raw = _json_loads(raw_text, {})
            if not isinstance(raw, dict):
                continue
            local_name = raw.get("local_name")
            if isinstance(local_name, str) and local_name.strip():
                local_names[str(fixture_id)] = local_name.strip()
                if isinstance(fixture_key, str) and fixture_key:
                    local_keys[str(fixture_id)] = fixture_key
        conn.execute("DELETE FROM source_rows")
        conn.execute("DELETE FROM source_tables")
        for table_name, table in source["tables"].items():
            used_row_ids: set[str] = set()
            for index, row in enumerate(table["rows"]):
                candidate = (
                    row.get("uuid")
                    or row.get("id")
                    or row.get("key")
                    or row.get("name")
                    or f"row-{index}"
                )
                row_id = str(candidate)
                if row_id in used_row_ids:
                    row_id = f"{row_id}#{index}"
                used_row_ids.add(row_id)
                conn.execute(
                    "INSERT INTO source_rows(table_name, row_id, data) VALUES (?, ?, ?)",
                    (table_name, row_id, _json_dumps(row)),
                )
            conn.execute(
                "INSERT INTO source_tables(table_name, row_count, imported_at) "
                "VALUES (?, ?, ?)",
                (table_name, len(table["rows"]), now),
            )

        conn.execute("DELETE FROM fixtures")
        ordered_fixtures = sorted(
            parsed["fixture_records"],
            key=lambda fixture: fixture.get("_public_order", 10**9),
        )
        for fixture in ordered_fixtures:
            local_name = local_names.get(str(fixture["id"]))
            if local_name:
                fixture["name"] = local_name
                raw = fixture.get("raw")
                raw = dict(raw) if isinstance(raw, dict) else {}
                raw["local_name"] = local_name
                fixture["raw"] = raw
        for record in preserved_rows:
            local_name = local_names.get(str(record["id"]))
            if not local_name:
                continue
            record["name"] = local_name
            light = record.get("light")
            if isinstance(light, dict):
                light["name"] = local_name
        final_lights = final_mesh.get("lights")
        if not isinstance(final_lights, list):
            final_lights = []
        for light in final_lights:
            if not isinstance(light, dict):
                continue
            local_name = local_names.get(str(light.get("id")))
            if local_name:
                light["name"] = local_name
        if local_keys:
            key_owners: dict[str, set[str]] = {}
            for fixture in ordered_fixtures:
                key_owners.setdefault(str(fixture.get("key") or ""), set()).add(
                    str(fixture["id"])
                )
            for record in preserved_rows:
                key_owners.setdefault(str(record.get("key") or ""), set()).add(
                    str(record["id"])
                )
            for light in final_lights:
                light_id = light.get("id")
                light_key = light.get("key")
                if light_id and light_key:
                    key_owners.setdefault(str(light_key), set()).add(str(light_id))
            for fixture in ordered_fixtures:
                local_key = local_keys.get(str(fixture["id"]))
                if not local_key:
                    continue
                current_key = str(fixture.get("key") or "")
                if local_key == current_key:
                    continue
                owners = key_owners.get(local_key, set()) - {str(fixture["id"])}
                if owners:
                    continue
                previous = key_owners.get(current_key)
                if previous is not None:
                    previous.discard(str(fixture["id"]))
                fixture["key"] = local_key
                key_owners.setdefault(local_key, set()).add(str(fixture["id"]))
                for light in final_lights:
                    if str(light.get("id")) == str(fixture["id"]):
                        light["key"] = local_key
        for fixture in ordered_fixtures:
            state = existing_states.get(fixture["id"])
            conn.execute(
                """
                INSERT INTO fixtures(
                    id, key, name, address, model, capabilities, state,
                    node_name, source_uuid, lifecycle, updated_at, raw
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    fixture["id"],
                    fixture["key"],
                    fixture["name"],
                    fixture["address"],
                    fixture["model"],
                    _json_dumps(fixture["capabilities"]),
                    state,
                    fixture["node_name"],
                    fixture["id"],
                    fixture["lifecycle"],
                    _iso_from_millis(fixture.get("update_time")),
                    _json_dumps(fixture["raw"]),
                ),
            )
        for record in preserved_rows:
            conn.execute(
                """
                INSERT INTO fixtures(
                    id, key, name, address, model, capabilities, state,
                    node_name, source_uuid, lifecycle, updated_at, raw
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    record["id"],
                    record["key"],
                    record["name"],
                    record["address"],
                    record["model"],
                    record["capabilities"],
                    record["state"],
                    record["node_name"],
                    record["source_uuid"],
                    record["lifecycle"],
                    record["updated_at"],
                    _json_dumps(record["raw"]),
                ),
            )
        conn.execute(
            """
            INSERT INTO mesh(singleton, config, updated_at) VALUES (1, ?, ?)
            ON CONFLICT(singleton) DO UPDATE SET
                config = excluded.config,
                updated_at = excluded.updated_at
            """,
            (_json_dumps(final_mesh), now),
        )

        local_rows = {
            (row[0], row[1]): row[2]
            for row in conn.execute(
                "SELECT kind, id, origin FROM collections WHERE origin = 'local'"
            )
        }
        rebuild_kinds = list(COLLECTION_KINDS)
        if not parsed.get("workspaces_source_available", True):
            # The source JSON/table disappeared (or the current account could
            # not be identified).  Keep the previously copied workspace layout
            # rather than deleting the user's only copy.
            rebuild_kinds.remove("workspaces")
        placeholders = ",".join("?" for _ in rebuild_kinds)
        conn.execute(
            "DELETE FROM collections WHERE origin = 'imported' AND kind IN ("
            + placeholders
            + ")",
            rebuild_kinds,
        )
        for kind in rebuild_kinds:
            for item in parsed[kind]:
                key = (kind, item["id"])
                if key in local_rows:
                    # Keep the user's local edit; imports never clobber it.
                    continue
                conn.execute(
                    """
                    INSERT INTO collections(
                        kind, id, name, data, origin, lifecycle, updated_at, raw
                    ) VALUES (?, ?, ?, ?, 'imported', ?, ?, '{}')
                    ON CONFLICT(kind, id) DO UPDATE SET
                        name = excluded.name,
                        data = excluded.data,
                        origin = 'imported',
                        lifecycle = excluded.lifecycle,
                        updated_at = excluded.updated_at
                    """,
                    (
                        kind,
                        item["id"],
                        item.get("name", ""),
                        _json_dumps(item),
                        item.get("lifecycle", "synced"),
                        item.get("updated_at"),
                    ),
                )

        preserved_ids = preservation["preserved_ids"]
        all_group_matched = False
        if preserved_ids:
            group_all = _to_int(final_mesh.get("groupAll"))
            if group_all is None:
                group_all = 0xC000
            for group_id, data in conn.execute(
                "SELECT id, data FROM collections WHERE kind = 'groups' ORDER BY rowid"
            ):
                item = _json_loads(data, None)
                if not isinstance(item, dict):
                    continue
                item_name = str(item.get("name") or "").strip().casefold()
                if not (
                    item.get("is_all")
                    or item_name == "all"
                    or item.get("address") == group_all
                ):
                    continue
                all_group_matched = True
                fixture_ids = item.get("fixture_ids")
                if not isinstance(fixture_ids, list):
                    fixture_ids = []
                fixture_ids = list(fixture_ids)
                for fixture_id in preserved_ids:
                    if fixture_id not in fixture_ids:
                        fixture_ids.append(fixture_id)
                item["fixture_ids"] = fixture_ids
                item["updated_at"] = now
                conn.execute(
                    "UPDATE collections SET data = ?, updated_at = ? "
                    "WHERE kind = 'groups' AND id = ?",
                    (_json_dumps(item), now, group_id),
                )
            if not all_group_matched:
                all_fixture_ids = [
                    str(row[0])
                    for row in conn.execute("SELECT id FROM fixtures ORDER BY rowid")
                ]
                group_id = str(
                    uuidlib.uuid5(
                        uuidlib.NAMESPACE_URL,
                        "amaran-all-group:"
                        + str(final_mesh.get("meshUUID") or final_mesh.get("netKey")),
                    )
                )
                item = {
                    "id": group_id,
                    "name": "All",
                    "fixture_ids": all_fixture_ids,
                    "type": 1,
                    "address": group_all,
                    "is_all": True,
                    "lifecycle": "active",
                    "updated_at": now,
                }
                conn.execute(
                    """
                    INSERT INTO collections(
                        kind, id, name, data, origin, lifecycle, updated_at, raw
                    ) VALUES ('groups', ?, 'All', ?, 'local', 'active', ?, '{}')
                    """,
                    (group_id, _json_dumps(item), now),
                )

        conn.execute("DELETE FROM settings WHERE origin = 'imported'")
        for row in parsed["settings"]:
            key = str(row.get("key"))
            value = row.get("value")
            if value is None:
                encoded = _json_dumps(None)
            elif isinstance(value, str):
                encoded = _json_dumps(value)
            else:
                encoded = _json_dumps(_jsonable(value))
            conn.execute(
                """
                INSERT INTO settings(key, value, origin, updated_at)
                VALUES (?, ?, 'imported', ?)
                ON CONFLICT(key) DO UPDATE SET
                    value = excluded.value,
                    origin = 'imported',
                    updated_at = excluded.updated_at
                WHERE settings.origin != 'local'
                """,
                (key, encoded, now),
            )

        if resources.get("available"):
            catalog_values = {
                "product_catalog": _json_dumps(resources.get("products")),
                "fixture_catalog": _json_dumps(resources.get("descriptors")),
                "source_types": _json_dumps(resources.get("source_types")),
                "source_version": _json_dumps(resources.get("version")),
                "imported_at": _json_dumps(now),
            }
            for key, value in catalog_values.items():
                conn.execute(
                    """
                    INSERT INTO catalog(key, value, updated_at) VALUES (?, ?, ?)
                    ON CONFLICT(key) DO UPDATE SET
                        value = excluded.value,
                        updated_at = excluded.updated_at
                    """,
                    (key, value, now),
                )

        parsed["mesh_config"] = final_mesh
        summary = parsed.get("summary")
        if isinstance(summary, dict):
            summary["preserved"] = {
                "sdk_fixtures": len(preserved_rows),
                "sdk_fixture_ids": preservation["preserved_ids"],
                "mesh_network_preserved": bool(
                    preservation["network_preserved"]
                ),
            }
            mesh_summary = summary.get("mesh")
            if isinstance(mesh_summary, dict):
                mesh_summary["lights"] = len(final_mesh.get("lights") or [])


# ----------------------------------------------------------------------
# vendor parameter conversion
# ----------------------------------------------------------------------
def _control_from_parameters(
    payload: Any, *, light_mode: int | None
) -> tuple[dict[str, Any], bool, list[str]]:
    """Map a vendor LightModeInfo/parameters blob to a canonical control.

    Only fields that are unambiguous are mapped. Unknown shapes are retained
    as parameters and reported through the returned unsupported list; no
    guessed colour or brightness value is invented.
    """
    if payload is None:
        return {}, False, ["missing_parameters"]
    data = payload
    if isinstance(payload, str):
        data = _json_loads(payload, None)
    if not isinstance(data, dict):
        return {}, False, ["parameters_not_json_object"]

    control: dict[str, Any] = {}
    unsupported: list[str] = []
    parameters: dict[str, Any] = {}

    def number(key: str) -> float | None:
        value = data.get(key)
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            return None
        return value

    brightness = number("brightness")
    intensity = number("intensity")
    brightness_valid = (
        brightness is not None and 0 <= brightness <= 100
    )
    if brightness is not None:
        if brightness_valid:
            control["brightness"] = brightness
        else:
            parameters["brightness"] = brightness
            unsupported.append("brightness_range")
    if not brightness_valid and intensity is not None:
        # Official OpenAPI raw range is 0..1000, the SDK sendBrightness call
        # takes 0..1000, and the native engine converts percent*10 / readback
        # intensity/10.  The desktop model's intensity_to_percent helper is the
        # same conversion.  Canonical brightness is therefore raw / 10.
        if 0 <= intensity <= 1000:
            control["brightness"] = round(intensity / 10.0, 1)
        else:
            parameters["intensity"] = intensity
            unsupported.append("intensity_range")
    elif brightness_valid and intensity is not None:
        if 0 <= intensity <= 1000 and abs(intensity / 10.0 - brightness) <= 0.51:
            pass
        else:
            parameters["intensity"] = intensity
            unsupported.append("intensity_brightness_conflict")

    cct = number("cct")
    if cct is not None and 1000 <= cct <= 20000:
        control["cct"] = cct
    elif cct is not None:
        parameters["cct"] = cct
        unsupported.append("cct_range")

    hue = number("hue")
    if hue is not None and 0 <= hue <= 360:
        control["hue"] = hue
    elif hue is not None:
        parameters["hue"] = hue
        unsupported.append("hue_range")

    saturation = number("sat")
    if saturation is None:
        saturation = number("saturation")
    if saturation is not None and 0 <= saturation <= 100:
        control["saturation"] = saturation
    elif saturation is not None:
        parameters["sat"] = saturation
        unsupported.append("saturation_range")

    gm = number("gm")
    if gm is not None and -100 <= gm <= 100:
        control["gm"] = gm
    elif gm is not None:
        parameters["gm"] = gm
        unsupported.append("gm_range")

    effect_mode = data.get("effect_mode")
    effect_type = data.get("effect_type")
    effect = effect_mode if effect_mode is not None else effect_type
    if effect is not None:
        control["effect"] = effect

    # Automatic mode inference only from fields actually present.
    if effect is not None:
        control["mode"] = "effect"
    elif "hue" in control or "saturation" in control:
        control["mode"] = "hsi"
    elif any(key in data for key in ("red", "green", "blue")) and all(
        isinstance(data.get(key), (int, float))
        and not isinstance(data.get(key), bool)
        for key in ("red", "green", "blue")
    ):
        colors = {key: data[key] for key in ("red", "green", "blue")}
        parameters.update(colors)
        control["mode"] = "rgb"
    elif "cct" in control:
        control["mode"] = "cct"
    elif "brightness" in control:
        control["mode"] = "brightness"

    for key in ("brightness", "intensity", "cct", "hue", "sat", "saturation", "gm"):
        if key in data and (
            isinstance(data[key], bool)
            or not isinstance(data[key], (int, float))
        ):
            parameters[key] = data[key]
            unsupported.append(f"{key}_format")

    for key, value in data.items():
        if key in {
            "brightness",
            "intensity",
            "cct",
            "hue",
            "sat",
            "saturation",
            "gm",
            "effect_mode",
            "effect_type",
            "red",
            "green",
            "blue",
        }:
            continue
        if re.search(
            r"token|secret|password|credential|mac_address|device_key|"
            r"net_key|app_key",
            key,
            re.IGNORECASE,
        ):
            continue
        parameters[key] = value
    if parameters:
        control["parameters"] = _jsonable(parameters)

    if not control and not unsupported:
        unsupported.append("empty_parameters")
    complete = bool(control) and not unsupported
    return control, complete, unsupported


def _model_from_name(name: str) -> str:
    text = re.sub(r"\s*#\s*\d+\s*$", "", name.strip())
    return text or name.strip() or "Amaran fixture"
