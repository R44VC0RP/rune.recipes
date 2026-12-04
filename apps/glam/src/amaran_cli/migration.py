"""Private SQLite schema for the standalone Amaran control engine.

The store is a private, deterministic SQLite database under AMARAN_HOME.
Migration is forward-only and idempotent; every write is transactional.
"""

from __future__ import annotations

import os
import sqlite3
from pathlib import Path

SCHEMA_VERSION = 2

_PRIVATE_DIR_MODE = 0o700
_PRIVATE_FILE_MODE = 0o600


def ensure_private_dir(path: Path) -> None:
    path = Path(path)
    path.mkdir(parents=True, exist_ok=True)
    try:
        os.chmod(path, _PRIVATE_DIR_MODE)
    except OSError:
        # A caller may point at a directory it cannot chmod (e.g. read-only
        # test fixture); SQLite will surface the real problem on connect.
        pass


def ensure_private_file(path: Path) -> None:
    path = Path(path)
    if path.exists():
        try:
            os.chmod(path, _PRIVATE_FILE_MODE)
        except OSError:
            pass


def configure(conn: sqlite3.Connection) -> None:
    conn.execute("PRAGMA foreign_keys = ON")
    conn.execute("PRAGMA busy_timeout = 5000")
    conn.execute("PRAGMA temp_store = MEMORY")
    conn.execute("PRAGMA secure_delete = ON")
    conn.execute("PRAGMA journal_mode = DELETE")
    conn.execute("PRAGMA synchronous = FULL")


SCHEMA = """
CREATE TABLE IF NOT EXISTS schema_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS fixtures (
    id          TEXT PRIMARY KEY,
    key         TEXT NOT NULL UNIQUE,
    name        TEXT NOT NULL,
    address     INTEGER,
    model       TEXT,
    capabilities TEXT NOT NULL DEFAULT '{}',
    state       TEXT,
    node_name   TEXT,
    source_uuid TEXT,
    lifecycle   TEXT NOT NULL DEFAULT 'unknown',
    updated_at  TEXT,
    raw         TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE IF NOT EXISTS collections (
    kind       TEXT NOT NULL,
    id         TEXT NOT NULL,
    name       TEXT NOT NULL,
    data       TEXT NOT NULL,
    origin     TEXT NOT NULL DEFAULT 'local',
    lifecycle  TEXT NOT NULL DEFAULT 'active',
    updated_at TEXT,
    raw        TEXT NOT NULL DEFAULT '{}',
    PRIMARY KEY (kind, id)
);

CREATE INDEX IF NOT EXISTS collections_kind ON collections(kind);

CREATE TABLE IF NOT EXISTS settings (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    origin     TEXT NOT NULL DEFAULT 'local',
    updated_at TEXT
);

CREATE TABLE IF NOT EXISTS mesh (
    singleton   INTEGER PRIMARY KEY CHECK (singleton = 1),
    config      TEXT NOT NULL,
    updated_at  TEXT
);

CREATE TABLE IF NOT EXISTS source_rows (
    table_name TEXT NOT NULL,
    row_id     TEXT NOT NULL,
    data       TEXT NOT NULL,
    PRIMARY KEY (table_name, row_id)
);

CREATE TABLE IF NOT EXISTS source_tables (
    table_name  TEXT PRIMARY KEY,
    row_count   INTEGER NOT NULL,
    imported_at TEXT
);

CREATE TABLE IF NOT EXISTS catalog (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at TEXT
);

-- Network-scoped local binding tombstones. Only one-way hashes are stored;
-- raw network/device keys and MAC addresses stay in the private mesh config.
CREATE TABLE IF NOT EXISTS local_bindings (
    network_id  TEXT NOT NULL,
    binding_id  TEXT NOT NULL,
    fixture_id  TEXT,
    fixture_key TEXT,
    node_address INTEGER,
    reason      TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    updated_at  TEXT,
    PRIMARY KEY (network_id, binding_id)
);

CREATE INDEX IF NOT EXISTS local_bindings_network
    ON local_bindings(network_id);
"""


def migrate(conn: sqlite3.Connection) -> None:
    """Create or upgrade the private store schema."""
    conn.executescript(SCHEMA)
    current = conn.execute(
        "SELECT value FROM schema_meta WHERE key = 'schema_version'"
    ).fetchone()
    if current is None:
        conn.execute(
            "INSERT INTO schema_meta(key, value) VALUES ('schema_version', ?)",
            (str(SCHEMA_VERSION),),
        )
    else:
        version = int(current[0])
        if version > SCHEMA_VERSION:
            raise RuntimeError(
                "store schema is newer than this build; upgrade Glam"
            )
        if version < SCHEMA_VERSION:
            # The schema above is additive; record the forward migration only
            # after its tables and indexes have been created.
            conn.execute(
                "UPDATE schema_meta SET value = ? "
                "WHERE key = 'schema_version'",
                (str(SCHEMA_VERSION),),
            )
    conn.commit()


def private_db_path(home: Path) -> Path:
    return Path(home) / "store.db"
