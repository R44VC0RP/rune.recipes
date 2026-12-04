"""BLE Mesh proxy client — network layer PDU construction/parsing and the
bleak-based connection to an amaran light's Mesh Proxy GATT service.

Protocol ported from the verified TypeScript implementation in
wesbos/amaran-BLE-control (src/mesh-controller.ts).

Key facts learned from that project:
  - All physical controls use the Telink proprietary opcode 0x26. Standard
    BLE Mesh models respond but are decoupled from the physical LED output.
  - The Telink proxy requires a handshake before it forwards PDUs:
    Set Filter Type (whitelist) -> wait Filter Status -> Add Addresses.

The app-level Transport (see transport.py) uses MeshStateStore so the mesh
source address, 24-bit sequence high-water mark and discovered IV index survive
reconnects and process restarts. Sequence numbers are reserved in blocks and
the high-water mark is persisted before any value is used, so a crash can skip
values but never reuse them. Nothing here is retried unless the caller asks for
it; physical controls are sent exactly once.
"""

import asyncio
import contextlib
import hashlib
import hmac
import json
import logging
import os
import random
import secrets
import tempfile
import threading
import time
from pathlib import Path

import fcntl

from .crypto import k2, k4, s1, aes_cmac, aes_ecb_block, aes_ccm_encrypt, aes_ccm_decrypt
from . import telink

log = logging.getLogger("amaran.mesh")

# Provisioner address (0x0001 is standard for SIG mesh provisioner).
LOCAL_ADDRESS = 0x0001
DEFAULT_TTL = 10
GROUP_ALL = 0xC000

# BLE UUIDs
PROXY_SERVICE = "00001828-0000-1000-8000-00805f9b34fb"
PROXY_DATA_IN = "00002add-0000-1000-8000-00805f9b34fb"  # write mesh messages here
PROXY_DATA_OUT = "00002ade-0000-1000-8000-00805f9b34fb"  # notifications come from here

# Proxy PDU types
PROXY_TYPE_NETWORK = 0x00
PROXY_TYPE_BEACON = 0x01
PROXY_TYPE_PROXY_CONFIG = 0x02

# Proxy configuration opcodes (BLE Mesh spec §6.5)
PROXY_CFG_SET_FILTER_TYPE = 0x00
PROXY_CFG_ADD_ADDRESSES = 0x01
PROXY_FILTER_WHITELIST = 0x00

# Bounded radio timings. Nothing in the native transport may wait forever.
SCAN_TIMEOUT = 6.0
CONNECT_TIMEOUT = 10.0
CONNECT_TIMEOUT_SLACK = 2.0
BEACON_TIMEOUT = 2.0
NOTIFY_START_TIMEOUT = 5.0
FILTER_STATUS_TIMEOUT = 1.5
WRITE_TIMEOUT = 5.0
DISCONNECT_TIMEOUT = 5.0
MAX_CONNECT_CANDIDATES = 8
STATUS_REQUEST_GAP = 0.15
STATUS_TIMEOUT = 2.5
NOTIFY_QUEUE_SIZE = 2048
FILTER_ADDRESS_CHUNK = 4

# Durable mesh identity / sequence state.
STATE_VERSION = 1
SEQUENCE_BLOCK = 256
MAX_SEQUENCE = 0xFFFFFF
MAX_SEQUENCE_EXCLUSIVE = 0x1000000
FIRST_SEQUENCE_MIN = 4_000_000
FIRST_SEQUENCE_MAX = 8_000_000
# The original verified controller used 12M-16M for a fixed 0x0001 source to
# reduce replay rejection after a state reset. A fresh pinned-source state uses
# the same range; an existing state always keeps its higher water mark.
PINNED_SEQUENCE_MIN = 12_000_000
PINNED_SEQUENCE_MAX = 16_000_000
SOURCE_ADDRESS_MIN = 0x0100
SOURCE_ADDRESS_MAX = 0x7EFF

# Serializes state-file transactions between stores in this process as well as
# the advisory flock between processes. State files are tiny; contention is
# irrelevant, and sequence overlap would be a correctness bug.
_STATE_PROCESS_LOCK = threading.Lock()


class MeshError(Exception):
    pass


class MeshStateError(MeshError):
    """Durable sequence/IV state could not be read, written or advanced."""


def _utc_now_iso() -> str:
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())


def network_id_from_net_key(net_key: bytes) -> bytes:
    """k3(NetKey) Network ID (8 bytes), as advertised in mesh service data."""
    return aes_cmac(aes_cmac(s1(b"smk3"), net_key), b"id64\x01")[8:16]


# ─── Durable mesh state ─────────────────────────────────────────────────────


class MeshStateStore:
    """Durable source address, sequence high-water mark, IV index and scan salt.

    The state file contains no mesh keys or credentials. It is written
    atomically with mode 0600 inside a private 0700 directory under home.
    Multiple processes sharing the same home serialize through an advisory
    file lock and receive disjoint sequence blocks.

    A deliberate deletion of the state file is not recoverable silently. With
    no pinned source a replacement random source address is allocated; with a
    pinned source (the native transport pins Telink's provisioner 0x0001) the
    sequence starts in the verified 12M-16M range. Replay protection in the
    fixtures is per source address, so no guarantee can be made after a state
    reset. The transport never resets or wraps a sequence in place.
    """

    def __init__(
        self,
        home: Path,
        *,
        fixture_addresses: list[int] | tuple[int, ...] = (),
        network_id: bytes | None = None,
        source_address: int | None = None,
        block_size: int = SEQUENCE_BLOCK,
    ) -> None:
        self._dir = Path(home).expanduser() / "native"
        self._path = self._dir / "transport-state.json"
        self._lock_path = self._dir / "transport-state.lock"
        self._fixture_addresses = frozenset(int(a) for a in fixture_addresses)
        self._network_id_hex = bytes(network_id).hex() if network_id is not None else None
        if source_address is not None:
            if isinstance(source_address, bool) or not isinstance(source_address, int):
                raise MeshStateError("pinned mesh source address must be an integer")
            if not 0x0001 <= source_address <= 0x7FFF:
                raise MeshStateError("pinned mesh source address must be unicast")
            if source_address in self._fixture_addresses:
                raise MeshStateError("mesh source address collides with a fixture address")
        self._pinned_src = source_address
        if block_size < 1:
            raise ValueError("block_size must be positive")
        self._block_size = int(block_size)
        self._thread_lock = threading.Lock()
        self._loaded = False
        self._src = 0
        self._iv = 0
        self._scan_salt = ""
        self._next: int | None = None
        self._until: int | None = None

    @property
    def path(self) -> Path:
        return self._path

    def _ensure_dir(self) -> None:
        try:
            self._dir.mkdir(mode=0o700, parents=True, exist_ok=True)
            os.chmod(self._dir, 0o700)
        except OSError as exc:
            raise MeshStateError(
                f"cannot create private transport state directory ({exc.strerror})"
            ) from exc

    @contextlib.contextmanager
    def _file_lock(self):
        with _STATE_PROCESS_LOCK:
            self._ensure_dir()
            try:
                fd = os.open(self._lock_path, os.O_CREAT | os.O_RDWR, 0o600)
            except OSError as exc:
                raise MeshStateError(
                    f"cannot open transport state lock ({exc.strerror})"
                ) from exc
            try:
                with contextlib.suppress(OSError):
                    os.chmod(self._lock_path, 0o600)
                fcntl.flock(fd, fcntl.LOCK_EX)
                yield
            finally:
                try:
                    fcntl.flock(fd, fcntl.LOCK_UN)
                finally:
                    os.close(fd)

    def _read_state(self) -> dict:
        try:
            with open(self._path, encoding="utf-8") as fh:
                state = json.load(fh)
        except FileNotFoundError:
            return {}
        except (OSError, ValueError) as exc:
            raise MeshStateError(
                "transport state file is unreadable or corrupt; refusing to reset "
                "sequence numbers"
            ) from exc
        if not isinstance(state, dict):
            raise MeshStateError("transport state file has an invalid shape")
        if state.get("version") != STATE_VERSION:
            raise MeshStateError(
                f"unsupported transport state version {state.get('version')!r}"
            )
        return state

    def _write_state(self, state: dict) -> None:
        self._ensure_dir()
        tmp_path: str | None = None
        try:
            fd, tmp_path = tempfile.mkstemp(
                prefix=".transport-state-", suffix=".tmp", dir=self._dir
            )
            os.chmod(tmp_path, 0o600)
            with os.fdopen(fd, "w", encoding="utf-8") as fh:
                json.dump(state, fh, sort_keys=True, indent=2)
                fh.write("\n")
                fh.flush()
                os.fsync(fh.fileno())
            os.replace(tmp_path, self._path)
            os.chmod(self._path, 0o600)
            tmp_path = None
            # Make the rename durable too. fsync on a directory is best-effort
            # on macOS; failure here must not lose the already-replaced file.
            with contextlib.suppress(OSError):
                dir_fd = os.open(self._dir, os.O_RDONLY)
                try:
                    os.fsync(dir_fd)
                finally:
                    os.close(dir_fd)
        except OSError as exc:
            raise MeshStateError(
                f"cannot write transport state ({exc.strerror})"
            ) from exc
        finally:
            if tmp_path:
                with contextlib.suppress(OSError):
                    os.unlink(tmp_path)

    @staticmethod
    def _int_field(state: dict, name: str, minimum: int, maximum: int | None = None) -> int:
        value = state.get(name)
        if isinstance(value, bool) or not isinstance(value, int):
            raise MeshStateError(f"transport state field {name!r} is missing or invalid")
        if value < minimum or (maximum is not None and value > maximum):
            raise MeshStateError(f"transport state field {name!r} is out of range")
        return value

    def _initial_sequence(self) -> int:
        if self._pinned_src is not None:
            return PINNED_SEQUENCE_MIN + secrets.randbelow(
                PINNED_SEQUENCE_MAX - PINNED_SEQUENCE_MIN + 1
            )
        return FIRST_SEQUENCE_MIN + secrets.randbelow(
            FIRST_SEQUENCE_MAX - FIRST_SEQUENCE_MIN + 1
        )

    def _choose_source_address(self, excluded: set[int] | frozenset[int]) -> int:
        span = SOURCE_ADDRESS_MAX - SOURCE_ADDRESS_MIN + 1
        for _ in range(64):
            candidate = SOURCE_ADDRESS_MIN + secrets.randbelow(span)
            if candidate not in excluded:
                return candidate
        for candidate in range(SOURCE_ADDRESS_MIN, SOURCE_ADDRESS_MAX + 1):
            if candidate not in excluded:
                return candidate
        raise MeshStateError("no free mesh source address is available")

    def _new_source_address(self, excluded: set[int] | frozenset[int]) -> int:
        if self._pinned_src is not None:
            if self._pinned_src in excluded:
                raise MeshStateError("pinned mesh source address collides with a fixture address")
            return self._pinned_src
        return self._choose_source_address(excluded)

    def _load_locked(self) -> None:
        if self._loaded:
            return
        state = self._read_state()
        changed = False
        now = _utc_now_iso()

        if not state:
            state = {
                "version": STATE_VERSION,
                "network_id": self._network_id_hex,
                "src": self._new_source_address(self._fixture_addresses),
                "iv_index": 0,
                "seq_reserved": self._initial_sequence(),
                "scan_salt": secrets.token_hex(16),
                "created_at": now,
                "updated_at": now,
            }
            changed = True
        else:
            salt = state.get("scan_salt")
            if not isinstance(salt, str) or len(salt) != 32:
                raise MeshStateError("transport state scan salt is missing or invalid")
            try:
                bytes.fromhex(salt)
            except ValueError as exc:
                raise MeshStateError("transport state scan salt is invalid") from exc

            self._int_field(state, "seq_reserved", 0, MAX_SEQUENCE_EXCLUSIVE)
            self._int_field(state, "iv_index", 0, 0xFFFFFFFF)
            src = self._int_field(state, "src", 0x0001, 0x7FFF)

            stored_network = state.get("network_id")
            if self._network_id_hex is not None and stored_network != self._network_id_hex:
                # A different mesh reuses the file. Sequence values are safe to
                # keep (they are only consumed, never repeated), but the IV
                # index and provisioner source address belong to the old mesh.
                state["network_id"] = self._network_id_hex
                state["src"] = self._new_source_address(self._fixture_addresses)
                state["iv_index"] = 0
                state["updated_at"] = now
                changed = True
            elif self._pinned_src is not None and src != self._pinned_src:
                # The Telink fixtures reply to the provisioner at 0x0001, so a
                # state file written by an earlier random-source build must be
                # migrated in place. Keep the existing sequence high-water
                # mark and IV; only the source identity changes.
                state["src"] = self._pinned_src
                state["updated_at"] = now
                changed = True
            elif self._pinned_src is None and src in self._fixture_addresses:
                state["src"] = self._choose_source_address(self._fixture_addresses)
                state["updated_at"] = now
                changed = True

        src = self._int_field(state, "src", 0x0001, 0x7FFF)
        self._iv = self._int_field(state, "iv_index", 0, 0xFFFFFFFF)
        self._scan_salt = state["scan_salt"]
        self._src = src

        if changed:
            self._write_state(state)
        self._loaded = True

    def _ensure_loaded_locked(self) -> None:
        if not self._loaded:
            with self._file_lock():
                self._load_locked()

    def source_address(self) -> int:
        with self._thread_lock:
            self._ensure_loaded_locked()
            return self._src

    @property
    def iv_index(self) -> int:
        with self._thread_lock:
            self._ensure_loaded_locked()
            return self._iv

    def _check_identity_locked(self, state: dict) -> None:
        """Reject a state file that another process rebound to a new identity."""
        src = self._int_field(state, "src", 0x0001, 0x7FFF)
        if src != self._src:
            raise MeshStateError(
                "mesh source address changed by another process; recreate the transport"
            )
        if (
            self._network_id_hex is not None
            and state.get("network_id") != self._network_id_hex
        ):
            raise MeshStateError("transport state network changed while in use")

    def _refresh_iv_locked(self, state: dict) -> bool:
        """Merge the persisted IV into this instance. Returns True if the disk
        copy needed repairing to the higher in-memory value."""
        self._check_identity_locked(state)
        disk_iv = self._int_field(state, "iv_index", 0, 0xFFFFFFFF)
        effective = max(disk_iv, self._iv)
        self._iv = effective
        if effective <= disk_iv:
            return False
        state["iv_index"] = effective
        state["updated_at"] = _utc_now_iso()
        return True

    def set_iv_index(self, iv_index: int) -> None:
        """Advance the persisted IV index monotonically.

        Multiple live stores may share one home. A stale instance must never
        write an older IV back over a newer one: the disk value wins when it is
        higher, and this instance is refreshed to that value before returning.
        The source address and sequence high-water mark are never replaced
        here.
        """
        if isinstance(iv_index, bool) or not isinstance(iv_index, int):
            raise MeshStateError("IV index must be an integer")
        if not 0 <= iv_index <= 0xFFFFFFFF:
            raise MeshStateError("IV index is out of range")
        with self._thread_lock:
            self._ensure_loaded_locked()
            with self._file_lock():
                state = self._read_state()
                if not state:
                    raise MeshStateError(
                        "transport state file disappeared; refusing to reset IV state"
                    )
                self._check_identity_locked(state)
                disk_iv = self._int_field(state, "iv_index", 0, 0xFFFFFFFF)
                effective = max(disk_iv, self._iv, iv_index)
                dirty = False
                if effective > disk_iv:
                    state["iv_index"] = effective
                    dirty = True
                if self._until is not None:
                    disk_next = self._int_field(
                        state, "seq_reserved", 0, MAX_SEQUENCE_EXCLUSIVE
                    )
                    if disk_next < self._until:
                        state["seq_reserved"] = self._until
                        dirty = True
                # Adopt the effective value before writing so a failed write
                # cannot leave this instance believing an older IV is current.
                self._iv = effective
                if dirty:
                    state["updated_at"] = _utc_now_iso()
                    self._write_state(state)
                if iv_index < disk_iv:
                    log.warning(
                        "ignoring stale IV index %d; persisted IV index is %d",
                        iv_index,
                        disk_iv,
                    )

    def _reserve_in_state_locked(self, state: dict) -> None:
        disk_next = self._int_field(state, "seq_reserved", 0, MAX_SEQUENCE_EXCLUSIVE)
        start = disk_next
        if self._until is not None and self._until > start:
            start = self._until
        if self._next is not None and self._next > start:
            start = self._next
        if start > MAX_SEQUENCE:
            raise MeshStateError(
                "mesh sequence number space exhausted; refusing to wrap"
            )

        end = min(start + self._block_size, MAX_SEQUENCE_EXCLUSIVE)
        state["seq_reserved"] = end
        state["iv_index"] = self._iv
        state["updated_at"] = _utc_now_iso()
        self._write_state(state)
        self._next = start
        self._until = end

    def next_seq(self) -> int:
        """Reserve/return the next sequence number.

        The state file is re-read under its lock on every call so another live
        store cannot leave this instance encrypting with a stale IV. The
        source address must still match; a rebound identity is an explicit
        error rather than silently reverting the file.
        """
        with self._thread_lock:
            self._ensure_loaded_locked()
            with self._file_lock():
                state = self._read_state()
                if not state:
                    raise MeshStateError(
                        "transport state file disappeared; refusing to reuse sequence numbers"
                    )
                dirty = self._refresh_iv_locked(state)

                disk_next = self._int_field(
                    state, "seq_reserved", 0, MAX_SEQUENCE_EXCLUSIVE
                )
                if self._until is not None and disk_next > self._until:
                    # Another backend (the SDK) reserved past this cached block.
                    # Drop it instead of handing out numbers that now belong to
                    # that newer reservation.
                    self._next = None
                    self._until = None
                elif self._until is not None and disk_next < self._until:
                    # Never let a stale writer expose reserved numbers again.
                    state["seq_reserved"] = self._until
                    dirty = True

                if self._next is None or self._next >= (self._until or 0):
                    self._reserve_in_state_locked(state)
                elif dirty:
                    state["updated_at"] = _utc_now_iso()
                    self._write_state(state)

                assert self._next is not None
                value = self._next
                self._next += 1
                return value

    def reserve_block(self, count: int, *, minimum: int | None = None) -> tuple[int, int]:
        """Atomically reserve ``[start, end)`` for one backend/operation.

        The state file's ``seq_reserved`` is advanced to ``end`` and fsynced
        before this returns, so a crash can skip values but can never hand the
        same sequence range to the native transport and the SDK. The source
        address and network identity must still match, and the persisted IV
        index is never lowered. ``minimum`` lets a migration preserve an older
        private high-water mark without allowing it to move backwards.
        """
        if isinstance(count, bool) or not isinstance(count, int) or count < 1:
            raise ValueError("sequence block count must be a positive integer")
        if count > MAX_SEQUENCE_EXCLUSIVE:
            raise ValueError("sequence block count is too large")
        if minimum is not None:
            if isinstance(minimum, bool) or not isinstance(minimum, int):
                raise ValueError("sequence minimum must be an integer")
            if not 0 <= minimum <= MAX_SEQUENCE_EXCLUSIVE:
                raise ValueError("sequence minimum is out of range")
        with self._thread_lock:
            self._ensure_loaded_locked()
            with self._file_lock():
                state = self._read_state()
                if not state:
                    raise MeshStateError(
                        "transport state file disappeared; refusing to reuse sequence numbers"
                    )
                self._refresh_iv_locked(state)
                disk_next = self._int_field(
                    state, "seq_reserved", 0, MAX_SEQUENCE_EXCLUSIVE
                )
                start = max(
                    disk_next,
                    self._until or 0,
                    self._next or 0,
                    minimum or 0,
                )
                if start > MAX_SEQUENCE:
                    raise MeshStateError(
                        "mesh sequence number space exhausted; refusing to wrap"
                    )
                end = start + count
                if end > MAX_SEQUENCE_EXCLUSIVE:
                    raise MeshStateError(
                        "sequence block does not fit in the 24-bit sequence space"
                    )
                state["seq_reserved"] = end
                state["iv_index"] = self._iv
                state["updated_at"] = _utc_now_iso()
                self._write_state(state)
                self._next = start
                self._until = end
                return start, end

    def scan_id(self, address: str) -> str:
        with self._thread_lock:
            self._ensure_loaded_locked()
            salt_hex = self._scan_salt
        key = bytes.fromhex(salt_hex)
        return hmac.new(key, address.encode("utf-8"), hashlib.sha256).hexdigest()[:12]


# ─── Nonces ──────────────────────────────────────────────────────────────────


def app_nonce(seq: int, src: int, dst: int, iv_index: int) -> bytes:
    return (
        bytes([0x01, 0x00])
        + seq.to_bytes(3, "big")
        + src.to_bytes(2, "big")
        + dst.to_bytes(2, "big")
        + iv_index.to_bytes(4, "big")
    )


def net_nonce(ctl: int, ttl: int, seq: int, src: int, iv_index: int) -> bytes:
    return (
        bytes([0x00, (ctl << 7) | (ttl & 0x7F)])
        + seq.to_bytes(3, "big")
        + src.to_bytes(2, "big")
        + b"\x00\x00"
        + iv_index.to_bytes(4, "big")
    )


def proxy_nonce(seq: int, src: int, iv_index: int) -> bytes:
    return (
        bytes([0x03, 0x00])
        + seq.to_bytes(3, "big")
        + src.to_bytes(2, "big")
        + b"\x00\x00"
        + iv_index.to_bytes(4, "big")
    )


def compute_pecb(priv_key: bytes, iv_index: int, privacy_random7: bytes) -> bytes:
    """PECB for network header obfuscation."""
    block = bytes(5) + iv_index.to_bytes(4, "big") + privacy_random7
    assert len(block) == 16
    return aes_ecb_block(priv_key, block)


# ─── Outbound PDU construction ───────────────────────────────────────────────


def _opcode_bytes(op: int) -> bytes:
    first = op & 0xFF
    if first < 0x80:
        return bytes([first])
    if first < 0xC0:
        return bytes([first, (op >> 8) & 0xFF])
    return bytes([first, (op >> 8) & 0xFF, (op >> 16) & 0xFF])


def build_proxy_pdu(
    app_key: bytes,
    aid: int,
    nid: int,
    enc_key: bytes,
    priv_key: bytes,
    seq: int,
    src: int,
    dst: int,
    iv_index: int,
    opcode: int,
    params: bytes,
    ttl: int = DEFAULT_TTL,
) -> bytes:
    """Build the full proxy PDU for a mesh access message (app-key encrypted)."""
    # 1. Access PDU = opcode + params
    access_pdu = _opcode_bytes(opcode) + params

    # 2. Encrypt access PDU with AppKey -> upper transport PDU
    upper_encrypted = aes_ccm_encrypt(app_key, app_nonce(seq, src, dst, iv_index), access_pdu, 4)

    # 3. Lower transport PDU = [AKF=1 | AID(6 bits)] + upper transport
    lower_transport = bytes([0x40 | (aid & 0x3F)]) + upper_encrypted

    # 4. Encrypt [DST + lowerTransport] with EncKey
    ctl = 0
    net_payload = dst.to_bytes(2, "big") + lower_transport
    encrypted_payload = aes_ccm_encrypt(enc_key, net_nonce(ctl, ttl, seq, src, iv_index), net_payload, 4)

    # 5. Obfuscate network header
    ivi = iv_index & 1
    pecb = compute_pecb(priv_key, iv_index, encrypted_payload[:7])
    hdr = bytes([(ctl << 7) | (ttl & 0x7F)]) + seq.to_bytes(3, "big") + src.to_bytes(2, "big")
    obfuscated = bytes(h ^ p for h, p in zip(hdr, pecb))

    # 6. Network PDU = [IVI|NID] + obfuscated header + encrypted payload
    network_pdu = bytes([(ivi << 7) | (nid & 0x7F)]) + obfuscated + encrypted_payload

    # 7. Proxy PDU = [SAR=0, TYPE=Network] + Network PDU
    return bytes([PROXY_TYPE_NETWORK]) + network_pdu


def build_proxy_config_pdu(
    nid: int,
    enc_key: bytes,
    priv_key: bytes,
    seq: int,
    src: int,
    iv_index: int,
    opcode: int,
    params: bytes,
) -> bytes:
    """Proxy Configuration PDU (BLE Mesh spec §6.5), CTL=1, encrypted with
    EncKey + proxy nonce (type 0x03)."""
    ctl, ttl, dst = 1, 0, 0x0000

    transport_pdu = bytes([opcode & 0x7F]) + params
    net_payload = dst.to_bytes(2, "big") + transport_pdu
    encrypted = aes_ccm_encrypt(enc_key, proxy_nonce(seq, src, iv_index), net_payload, 4)

    ivi = iv_index & 1
    pecb = compute_pecb(priv_key, iv_index, encrypted[:7])
    hdr = bytes([(ctl << 7) | ttl]) + seq.to_bytes(3, "big") + src.to_bytes(2, "big")
    obfuscated = bytes(h ^ p for h, p in zip(hdr, pecb))

    network_pdu = bytes([(ivi << 7) | (nid & 0x7F)]) + obfuscated + encrypted
    return bytes([PROXY_TYPE_PROXY_CONFIG]) + network_pdu


# ─── Inbound PDU parsing ─────────────────────────────────────────────────────


def parse_iv_index_from_proxy(data: bytes) -> int | None:
    """Parse IV index from a Secure Network Beacon proxy PDU.

    Layout verified live and against the wesbos reference:
    proxy type | beacon type (0x01) | flags | Network ID (8) | IV index (4) | auth.
    """
    if len(data) < 23:
        return None
    if (data[0] & 0x3F) != PROXY_TYPE_BEACON or data[1] != 0x01:
        return None
    return int.from_bytes(data[11:15], "big")


def adv_network_id(advertisement) -> bytes | None:
    """Return the Network ID from Mesh Proxy service data, when advertised."""
    service_data = getattr(advertisement, "service_data", None) or {}
    raw = service_data.get(PROXY_SERVICE)
    if raw is None:
        for key, value in service_data.items():
            if str(key).lower() == PROXY_SERVICE.lower():
                raw = value
                break
    if raw is None:
        return None
    try:
        raw = bytes(raw)
    except (TypeError, ValueError):
        return None
    if len(raw) == 8:
        return raw
    if len(raw) >= 9 and raw[0] == 0x00:
        return raw[1:9]
    return None


def adv_mac(advertisement) -> str | None:
    """Telink lights embed their MAC in manufacturer data (company 0x0211),
    little-endian after a leading flag byte."""
    data = (getattr(advertisement, "manufacturer_data", None) or {}).get(0x0211)
    if data and len(data) >= 7:
        return ":".join(f"{b:02X}" for b in data[1:7])
    return None


def normalize_mac(value: str | None) -> str | None:
    if not isinstance(value, str):
        return None
    value = value.strip().replace("-", ":").upper()
    return value or None


class InboundMessage:
    def __init__(self, seq: int, src: int, dst: int, access_pdu: bytes):
        self.seq, self.src, self.dst = seq, src, dst
        op = access_pdu[0]
        if op < 0x80:
            self.opcode, self.params = op, access_pdu[1:]
        elif op < 0xC0:
            self.opcode = access_pdu[0] | (access_pdu[1] << 8)
            self.params = access_pdu[2:]
        else:
            self.opcode = access_pdu[0] | (access_pdu[1] << 8) | (access_pdu[2] << 16)
            self.params = access_pdu[3:]


# ─── Controller ──────────────────────────────────────────────────────────────


class MeshController:
    """Connects to one amaran light's Mesh Proxy GATT service and sends
    mesh messages to any address in the network.

    A passed state store makes the source address, sequence and IV index
    durable. Without it the controller keeps its historical in-memory behaviour
    (random high sequence, fixed source address), which is only for the legacy
    CLI.
    """

    def __init__(
        self,
        net_key_hex: str,
        app_key_hex: str,
        src: int | None = None,
        state: MeshStateStore | None = None,
    ):
        net_key = bytes.fromhex(net_key_hex)
        self.app_key = bytes.fromhex(app_key_hex)
        self.nid, self.enc_key, self.priv_key = k2(net_key)
        self.aid = k4(self.app_key)
        self.network_id = network_id_from_net_key(net_key)
        self._beacon_network_id: bytes | None = None
        self._beacon_foreign = False
        self._beacon_event = asyncio.Event()
        self._filter_status_event = asyncio.Event()
        self._preferred_macs: set[str] = set()

        self._state = state
        if state is not None:
            self.src = state.source_address()
            self.iv_index = state.iv_index
            self.seq = 0
        else:
            self.src = LOCAL_ADDRESS if src is None else int(src)
            if not 0x0001 <= self.src <= 0x7FFF:
                raise ValueError("source address must be a unicast mesh address")
            self.iv_index = 0
            # Legacy path only: random high start avoids replay rejection
            # between runs. The standalone app always passes a state store.
            self.seq = random.randint(12_000_000, 16_000_000)

        self.client = None
        self.device = None
        self._char_in = None
        self._char_out = None
        self._notify_queue: asyncio.Queue[bytes] = asyncio.Queue(maxsize=NOTIFY_QUEUE_SIZE)
        self._dropped_notifications = 0
        self._filter_chunk = FILTER_ADDRESS_CHUNK
        self._connected_name: str | None = None
        self._connected_network_match: bool | None = None

    # ── scanning ────────────────────────────────────────────────────────────

    @staticmethod
    async def scan(timeout: float = SCAN_TIMEOUT, network_id: bytes | None = None) -> list:
        """Return [(BLEDevice, AdvertisementData)] for devices advertising the
        Mesh Proxy service, stopping early when the requested network appears."""
        from bleak import BleakScanner

        found: dict[str, tuple] = {}
        ready = asyncio.Event()

        def on_detect(dev, adv):
            found[dev.address] = (dev, adv)
            if network_id is not None and adv_network_id(adv) == network_id:
                ready.set()

        async with BleakScanner(on_detect, service_uuids=[PROXY_SERVICE]):
            try:
                await asyncio.wait_for(ready.wait(), timeout=max(0.0, timeout))
            except asyncio.TimeoutError:
                pass
        return list(found.values())

    # ── connect / handshake ─────────────────────────────────────────────────

    @property
    def is_connected(self) -> bool:
        client = self.client
        return bool(client is not None and getattr(client, "is_connected", False))

    @property
    def connected_name(self) -> str | None:
        return self._connected_name

    @property
    def connected_network_match(self) -> bool | None:
        return self._connected_network_match

    @property
    def connected_address(self) -> str | None:
        device = self.device
        return getattr(device, "address", None) if device is not None else None

    def _network_match(self, adv) -> bool | None:
        advertised = adv_network_id(adv)
        if advertised is None:
            return None
        return advertised == self.network_id

    def _rank(self, item) -> tuple[int, int]:
        dev, adv = item
        match = self._network_match(adv)
        if match is True:
            return (0, 0)
        mac = normalize_mac(adv_mac(adv))
        if mac and mac in self._preferred_macs:
            return (1, 0)
        if match is None:
            return (2, 0)
        return (3, 0)

    async def connect(
        self,
        devices: list,
        preferred_macs: list[str] | None = None,
        connect_timeout: float = CONNECT_TIMEOUT,
        max_candidates: int = MAX_CONNECT_CANDIDATES,
        deadline: float | None = None,
    ) -> str:
        """Try scanned proxy candidates until the filter handshake completes.

        Candidates advertising a different mesh Network ID are skipped before
        the radio is touched. Candidates whose advertised MAC belongs to our
        mesh go first, then unknown proxies, then devices from other mesh
        networks (which are also rejected by the beacon check).
        """
        from bleak import BleakClient

        if self.is_connected:
            return self._connected_name or "connected"
        if not devices:
            raise MeshError(
                "No lights found advertising the mesh proxy service. "
                "Check Bluetooth is on and quit the amaran Desktop app."
            )

        self._preferred_macs = {
            mac for mac in (normalize_mac(value) for value in (preferred_macs or [])) if mac
        }
        candidates = []
        for item in devices:
            dev, adv = item
            match = self._network_match(adv)
            if match is False:
                continue
            candidates.append(item)
        candidates.sort(key=self._rank)
        candidates = candidates[: max(1, int(max_candidates))]

        last_err: Exception | None = None
        for dev, adv in candidates:
            if deadline is not None:
                remaining = deadline - time.monotonic()
                if remaining <= 1.0:
                    break
                connect_wait = min(
                    connect_timeout + CONNECT_TIMEOUT_SLACK,
                    max(1.0, remaining - 4.5),
                )
            else:
                connect_wait = connect_timeout + CONNECT_TIMEOUT_SLACK

            name = adv.local_name or dev.name or "mesh proxy"
            client = None
            try:
                client = BleakClient(
                    dev,
                    services=[PROXY_SERVICE],
                    timeout=connect_timeout,
                    disconnected_callback=self._on_disconnected,
                )
                await asyncio.wait_for(client.connect(), timeout=connect_wait)
                self.client = client  # set before handshake: it writes PDUs
                self._filter_chunk = self._mtu_filter_chunk(client)
                await self._handshake(client)
                self.device = dev
                self._connected_name = name
                self._connected_network_match = self._network_match(adv)
                log.info("connected via mesh proxy")
                return name
            except MeshStateError:
                if self.client is client:
                    self.client = None
                await self._safe_disconnect(client)
                raise
            except Exception as exc:
                last_err = exc
                log.info("mesh proxy connect attempt failed (%s)", type(exc).__name__)
                if self.client is client:
                    self.client = None
                await self._safe_disconnect(client)

        reason = type(last_err).__name__ if last_err is not None else "no matching mesh proxy found"
        raise MeshError(f"Could not establish a mesh proxy connection ({reason})")

    async def _handshake(self, client) -> None:
        """Mirror of the Telink SDK's normalConnectPeripheral: subscribe to
        Data Out, 500ms pause, Set Filter Type (whitelist), wait for Filter
        Status, then Add Addresses."""
        char_in = client.services.get_characteristic(PROXY_DATA_IN)
        char_out = client.services.get_characteristic(PROXY_DATA_OUT)
        if not char_in or not char_out:
            raise MeshError("mesh proxy characteristics not found")
        self._char_in = char_in
        self._char_out = char_out
        self._beacon_event.clear()
        self._beacon_network_id = None
        self._beacon_foreign = False
        self._filter_status_event.clear()
        self._drain_notify_queue()

        try:
            await asyncio.wait_for(
                client.start_notify(char_out, self._on_notify),
                timeout=NOTIFY_START_TIMEOUT,
            )
        except Exception as exc:
            raise MeshError("could not subscribe to mesh proxy notifications") from exc

        # IV index from Secure Network Beacon (usually 0); don't block long.
        # A beacon from a different Network ID is recorded so the handshake can
        # reject a neighbour's proxy before writing to it.
        try:
            await asyncio.wait_for(self._beacon_event.wait(), timeout=BEACON_TIMEOUT)
        except asyncio.TimeoutError:
            if self._beacon_foreign and self._beacon_network_id is None:
                raise MeshError("proxy belongs to a different mesh network — skipping")
            log.info("no beacon received; using IV index %d", self.iv_index)

        await asyncio.sleep(0.5)

        # 1. Set Filter Type = whitelist
        await self._write_proxy_config(PROXY_CFG_SET_FILTER_TYPE, bytes([PROXY_FILTER_WHITELIST]))
        log.info("→ proxy: Set Filter Type = whitelist")

        # 2. Wait for Filter Status. amaran fixtures (Halo/T2c firmware) set
        #    the filter but never send the status reply, so a timeout here is
        #    fine — proceed regardless (verified against live lights).
        try:
            await asyncio.wait_for(self._filter_status_event.wait(), timeout=FILTER_STATUS_TIMEOUT)
        except asyncio.TimeoutError:
            log.info("no filter status reply (expected on amaran firmware) — continuing")

        # 3. Whitelist us + broadcast + group-all. Fixture unicast addresses
        #    are added by the caller (Transport) after connect.
        await self.add_filter_addresses([self.src, 0xFFFF, GROUP_ALL])
        await asyncio.sleep(0.3)
        log.info("proxy filter configured")

    async def _write_proxy_config(self, opcode: int, params: bytes) -> None:
        seq = self._next_seq()
        iv_index = self.iv_index
        pdu = build_proxy_config_pdu(
            self.nid,
            self.enc_key,
            self.priv_key,
            seq,
            self.src,
            iv_index,
            opcode,
            params,
        )
        await self._write_pdu(pdu)

    @staticmethod
    def _mtu_filter_chunk(client) -> int:
        """Largest Add Addresses count that fits one ATT write at this MTU.

        A proxy-config PDU is 15 + 2*N bytes. Bleak reports the negotiated ATT
        MTU; its usable value length is MTU-3. On macOS (MTU ~185) this stays
        at the protocol-friendly maximum of 4; at the minimum MTU of 23 it
        drops to 2 so the handshake does not depend on a large MTU.
        """
        mtu = getattr(client, "mtu_size", None)
        if isinstance(mtu, bool) or not isinstance(mtu, int) or mtu <= 0:
            return FILTER_ADDRESS_CHUNK
        usable = max(0, mtu - 3)
        count = (usable - 15) // 2
        return max(1, min(FILTER_ADDRESS_CHUNK, count))

    async def add_filter_addresses(self, addresses: list[int]) -> None:
        """Add unicast/group addresses to the proxy whitelist in MTU-safe chunks."""
        unique: list[int] = []
        seen: set[int] = set()
        for address in addresses:
            if not isinstance(address, int) or isinstance(address, bool):
                raise ValueError("filter addresses must be integers")
            if not 0x0000 <= address <= 0xFFFF:
                raise ValueError("filter address out of range")
            if address not in seen:
                seen.add(address)
                unique.append(address)

        chunk_size = max(1, int(self._filter_chunk))
        for start in range(0, len(unique), chunk_size):
            chunk = unique[start : start + chunk_size]
            buf = b"".join(a.to_bytes(2, "big") for a in chunk)
            pdu = build_proxy_config_pdu(
                self.nid,
                self.enc_key,
                self.priv_key,
                self._next_seq(),
                self.src,
                self.iv_index,
                PROXY_CFG_ADD_ADDRESSES,
                buf,
            )
            log.info("→ proxy: Add Addresses %s", [hex(a) for a in chunk])
            await self._write_pdu(pdu)
            if start + chunk_size < len(unique):
                await asyncio.sleep(0.05)

    async def _write_pdu(self, pdu: bytes) -> None:
        client = self.client
        if client is None or not getattr(client, "is_connected", False):
            raise MeshError("not connected")
        if self._char_in is None:
            raise MeshError("mesh proxy write characteristic is unavailable")
        try:
            await asyncio.wait_for(
                client.write_gatt_char(self._char_in, pdu, response=False),
                timeout=WRITE_TIMEOUT,
            )
        except asyncio.TimeoutError as exc:
            raise MeshError("mesh proxy write timed out") from exc
        except Exception as exc:
            raise MeshError("mesh proxy write failed") from exc

    async def _safe_disconnect(self, client) -> None:
        if client is None:
            return
        try:
            await asyncio.wait_for(client.disconnect(), timeout=DISCONNECT_TIMEOUT)
        except Exception:
            pass

    def _on_disconnected(self, client) -> None:
        if self.client is client:
            self.client = None
            self._char_in = None
            self._char_out = None
            self.device = None
            self._connected_name = None
            self._connected_network_match = None
            log.info("mesh proxy disconnected")

    # ── notify handling ─────────────────────────────────────────────────────

    def _set_iv_index(self, iv_index: int) -> None:
        if iv_index <= self.iv_index:
            return
        if self._state is not None:
            try:
                self._state.set_iv_index(iv_index)
                # The store merges with the persisted maximum. Adopt that
                # effective value so this instance never encrypts with less.
                self.iv_index = max(self.iv_index, self._state.iv_index)
                return
            except MeshStateError as exc:
                log.error("could not persist IV index: %s", exc)
                self.iv_index = max(self.iv_index, self._state.iv_index, iv_index)
                return
        self.iv_index = max(self.iv_index, iv_index)

    def _enqueue_notification(self, network_pdu: bytes) -> None:
        try:
            self._notify_queue.put_nowait(network_pdu)
            return
        except asyncio.QueueFull:
            pass
        # Keep the newest traffic: late status replies matter more than old ones.
        with contextlib.suppress(asyncio.QueueEmpty):
            self._notify_queue.get_nowait()
        self._dropped_notifications += 1
        with contextlib.suppress(asyncio.QueueFull):
            self._notify_queue.put_nowait(network_pdu)

    def _drain_notify_queue(self) -> None:
        while True:
            try:
                self._notify_queue.get_nowait()
            except asyncio.QueueEmpty:
                return

    def _on_notify(self, _char, data: bytearray) -> None:
        if not data:
            return
        data = bytes(data)
        ptype = data[0] & 0x3F
        if ptype == PROXY_TYPE_PROXY_CONFIG:
            self._filter_status_event.set()
            return
        iv = parse_iv_index_from_proxy(data)
        if iv is not None:
            network_id = data[3:11]
            if network_id == self.network_id:
                self._beacon_network_id = network_id
                if iv > self.iv_index:
                    self._set_iv_index(iv)
                    log.info("← Secure Network Beacon — IV Index: %#010x", iv)
                self._beacon_event.set()
            else:
                self._beacon_foreign = True
            return
        if ptype == PROXY_TYPE_NETWORK:
            self._enqueue_notification(data[1:])

    def _decrypt_network_pdu(self, net: bytes) -> InboundMessage | None:
        """Decrypt an inbound network PDU (from Data Out notifications)."""
        if len(net) < 7 + 6:
            return None
        ivi, nid = net[0] >> 7, net[0] & 0x7F
        if nid != self.nid:
            return None
        # IV index matching the received IVI (handle boundary by parity).
        iv = self.iv_index if (self.iv_index & 1) == ivi else self.iv_index - 1
        if iv < 0:
            return None
        obfuscated, enc = net[1:7], net[7:]
        pecb = compute_pecb(self.priv_key, iv, enc[:7])
        hdr = bytes(o ^ p for o, p in zip(obfuscated, pecb))
        ctl, seq, src = hdr[0] >> 7, int.from_bytes(hdr[1:4], "big"), int.from_bytes(hdr[4:6], "big")
        mic_len = 8 if ctl else 4
        if len(enc) < 2 + 1 + mic_len:
            return None
        try:
            plain = aes_ccm_decrypt(self.enc_key, net_nonce(ctl, hdr[0] & 0x7F, seq, src, iv), enc, mic_len)
        except Exception:
            return None
        dst, lower = int.from_bytes(plain[:2], "big"), plain[2:]
        if ctl or len(lower) < 1 + 4:
            return None
        seg, akf, aid = lower[0] & 0x80, lower[0] & 0x40, lower[0] & 0x3F
        if seg or not akf or aid != self.aid:
            return None  # segmented messages not supported (status replies fit in one)
        try:
            access_pdu = aes_ccm_decrypt(self.app_key, app_nonce(seq, src, dst, iv), lower[1:], 4)
        except Exception:
            return None
        return InboundMessage(seq, src, dst, access_pdu)

    # ── sending ─────────────────────────────────────────────────────────────

    def _next_seq(self) -> int:
        if self._state is not None:
            seq = self._state.next_seq()
            # next_seq re-reads and merges the persisted IV under the file
            # lock. Never let an in-memory value from a beacon observation
            # regress just because persistence was temporarily unavailable.
            self.iv_index = max(self.iv_index, self._state.iv_index)
            return seq
        next_seq = self.seq + 1
        if next_seq > MAX_SEQUENCE:
            raise MeshStateError("mesh sequence number space exhausted; refusing to wrap")
        self.seq = next_seq
        return self.seq

    async def send(self, dst: int, opcode: int, params: bytes, retries: int = 1) -> None:
        """Send one access message. Retries default to 1: a physical control is
        never repeated by the transport unless the caller explicitly asks."""
        if isinstance(retries, bool) or not isinstance(retries, int) or retries < 1:
            raise ValueError("retries must be an integer >= 1")
        if retries > 3:
            raise ValueError("at most 3 retries are permitted")
        if not self.is_connected:
            raise MeshError("not connected")
        for attempt in range(retries):
            seq = self._next_seq()
            iv_index = self.iv_index
            pdu = build_proxy_pdu(
                self.app_key,
                self.aid,
                self.nid,
                self.enc_key,
                self.priv_key,
                seq,
                self.src,
                dst,
                iv_index,
                opcode,
                params,
            )
            log.debug("→ dst=%#06x op=%#04x try=%d/%d", dst, opcode, attempt + 1, retries)
            await self._write_pdu(pdu)
            if attempt + 1 < retries:
                await asyncio.sleep(0.08)

    # Telink 0x26 convenience wrappers (intensity 0..1000)

    async def set_onoff(self, dst: int, on: bool) -> None:
        await self.send(dst, telink.OP_TELINK_CMD, telink.onoff(on), retries=1)

    async def set_brightness(self, dst: int, intensity: int) -> None:
        await self.send(dst, telink.OP_TELINK_CMD, telink.brightness(intensity), retries=1)

    async def set_cct(self, dst: int, kelvin: int, intensity: int, gm: int = 0) -> None:
        await self.send(dst, telink.OP_TELINK_CMD, telink.cct(kelvin, intensity, gm), retries=1)

    async def set_hsi(self, dst: int, hue: float, sat: float, intensity: int) -> None:
        await self.send(dst, telink.OP_TELINK_CMD, telink.hsi(hue, sat, intensity), retries=1)

    async def request_status(self, dst: int) -> None:
        await self.send(dst, telink.OP_TELINK_CMD, telink.status_request(), retries=1)

    async def collect_status(
        self,
        addresses: list[int] | None = None,
        timeout: float = STATUS_TIMEOUT,
    ) -> dict[int, telink.TelinkStatus]:
        """Collect decoded light states by source address.

        With addresses, stale replies are dropped, a fresh status request is
        sent once to each address, and collection stops when all requested
        lights reply or the deadline passes. Without addresses (legacy CLI
        path) it only drains replies already queued for timeout seconds.
        """
        states: dict[int, telink.TelinkStatus] = {}
        expected = set(addresses or [])
        if addresses is not None:
            self._drain_notify_queue()
            for index, address in enumerate(addresses):
                if index:
                    await asyncio.sleep(STATUS_REQUEST_GAP)
                await self.request_status(address)

        deadline = time.monotonic() + max(0.0, timeout)
        while (not expected or not expected.issubset(states)) and time.monotonic() < deadline:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                break
            try:
                net = await asyncio.wait_for(self._notify_queue.get(), timeout=remaining)
            except asyncio.TimeoutError:
                break
            msg = self._decrypt_network_pdu(net)
            if not msg or msg.opcode != telink.OP_TELINK_CMD:
                continue
            if expected and msg.src not in expected:
                continue
            status = telink.decode_status(msg.params)
            if status is not None:
                states[msg.src] = status
        return states

    async def disconnect(self) -> None:
        client = self.client
        self.client = None
        self._char_in = None
        self._char_out = None
        self.device = None
        self._connected_name = None
        self._connected_network_match = None
        self._beacon_event.clear()
        self._filter_status_event.clear()
        self._drain_notify_queue()
        if client is not None:
            await self._safe_disconnect(client)
