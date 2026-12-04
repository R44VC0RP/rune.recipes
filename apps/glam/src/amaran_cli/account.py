"""Private account and cloud session manager for the standalone control engine.

This module owns the account migration/session boundary. It reuses the vendor
HTTP client for network calls and never exposes vendor tokens, OpenAPI keys,
avatar/signed URLs, raw mesh data or raw vendor responses to the UI/MCP layer.

Storage is private: account.json is written atomically with mode 0600 inside a
0700 home directory. The imported desktop user.json is only read, never changed.
"""

from __future__ import annotations

import asyncio
import json
import os
import stat
import subprocess
import tempfile
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Mapping

from .vendor import (
    AGGREGATE_UPDATE_TIME_KEYS,
    VendorAuthRequired,
    VendorClient,
    VendorConfigurationError,
    VendorError,
    VendorHTTPError,
    VendorNetworkError,
    VendorResponseError,
    VendorSchemaError,
    VendorUnsupported,
)

__all__ = ["AccountError", "AccountManager", "desktop_user_json_path"]

ACCOUNT_VERSION = 1
ACCOUNT_FILE = "account.json"
CLOUD_SNAPSHOT_FILE = "cloud_snapshot.json"

_MAX_ACCOUNT_BYTES = 4 * 1024 * 1024
_MAX_USER_JSON_BYTES = 2 * 1024 * 1024
_MAX_SNAPSHOT_BYTES = 32 * 1024 * 1024
_MAX_NAME = 512
_MAX_ACCOUNT = 256
_MAX_TOKEN = 8192

_CLOUD_CAPABILITIES = {
    "cloud.import_list": True,
    "cloud.sync_pull": True,
    "cloud.sync_push": False,
    "cloud.import_confirm": False,
}


def desktop_user_json_path() -> Path:
    """The observed desktop account file, read-only during migration."""

    return Path.home() / "Library" / "Application Support" / "amaran Desktop" / "user.json"


class AccountError(ValueError):
    """Safe account error. The message never includes credentials or values."""

    def __init__(self, code: str, message: str):
        self.code = code
        super().__init__(message)


class AccountManager:
    """Private account migration plus user-triggered account/cloud actions."""

    def __init__(self, home: Path):
        self.home = Path(home)
        self.account_path = self.home / ACCOUNT_FILE
        self.snapshot_path = self.home / CLOUD_SNAPSHOT_FILE
        self._lock = asyncio.Lock()

    # -- public dispatch -------------------------------------------------

    async def dispatch(self, action: str, args: Mapping[str, Any] | None = None) -> dict[str, Any]:
        if not isinstance(action, str) or not action:
            raise AccountError("invalid_action", "A non-empty account action is required")
        if args is None:
            args = {}
        if not isinstance(args, Mapping):
            raise AccountError("invalid_argument", "args must be an object")
        async with self._lock:
            return await self._dispatch(action, args)

    async def _dispatch(self, action: str, args: Mapping[str, Any]) -> dict[str, Any]:
        if action == "account.status":
            return await self._status(args)
        if action == "account.import":
            return await self._import(args)
        if action == "account.login":
            return await self._login_password(args)
        if action == "account.code":
            return await self._login_code(args)
        if action == "account.refresh":
            return await self._refresh()
        if action == "account.logout":
            return await self._logout(args)
        if action == "cloud.import_list":
            return await self._cloud_import_list()
        if action == "cloud.sync_pull":
            return await self._cloud_sync_pull(args)
        if action in {"cloud.sync_push", "cloud.import_confirm"}:
            raise AccountError(
                "unsupported",
                "Cloud sync writes and import confirmation are not implemented; "
                "this client is read-only for vendor cloud data.",
            )
        raise AccountError("unknown_action", "Unknown account or cloud action")

    # -- account.status --------------------------------------------------

    async def _status(self, args: Mapping[str, Any]) -> dict[str, Any]:
        verify = args.get("verify", False)
        if not isinstance(verify, bool):
            raise AccountError("invalid_argument", "verify must be a boolean")
        doc = self._load_doc()
        if not doc:
            return {
                "configured": False,
                "signed_in": False,
                "user": None,
                "session": {"present": False},
                "capabilities": dict(_CLOUD_CAPABILITIES),
            }
        user = self._doc_user(doc)
        token = self._doc_token(doc)
        result = self._status_result(doc, verified=False)
        if verify:
            if not token:
                raise AccountError(
                    "not_signed_in",
                    "No imported or saved vendor session is available.",
                )
            region = self._region_from_user(user)
            if region is None:
                raise AccountError(
                    "region_missing",
                    "The account has no valid vendor region; re-import the desktop account.",
                )
            client = self._client(region)
            data = await self._call_vendor(
                client.get_user_info(token=token),
                "account.status",
            )
            if not isinstance(data, dict):
                raise AccountError(
                    "vendor_schema_error",
                    "The vendor returned an unexpected account profile.",
                )
            profile = data.get("user_info") if isinstance(data.get("user_info"), Mapping) else data
            result = self._status_result(doc, verified=True, verified_data=profile)
        return result

    # -- migration -------------------------------------------------------

    async def _import(self, args: Mapping[str, Any]) -> dict[str, Any]:
        overwrite = args.get("overwrite", False)
        if not isinstance(overwrite, bool):
            raise AccountError("invalid_argument", "overwrite must be a boolean")
        if self.account_path.exists() and not overwrite:
            raise AccountError(
                "account_exists",
                "Account data already exists; pass overwrite=true to replace it.",
            )
        source = desktop_user_json_path()
        if not source.is_file():
            raise AccountError(
                "source_missing",
                "The amaran Desktop user.json file was not found.",
            )
        root = self._read_json_file(source, _MAX_USER_JSON_BYTES)
        current = root.get("current_user") if isinstance(root, dict) else None
        if not isinstance(current, dict):
            raise AccountError(
                "source_invalid",
                "The amaran Desktop user.json does not contain current_user.",
            )
        token = self._optional_token(current.get("token"))
        openapi = current.get("openapi")
        openapi = dict(openapi) if isinstance(openapi, dict) else {}
        user = {
            key: value
            for key, value in current.items()
            if key not in {"token", "openapi"}
        }
        if not isinstance(user.get("country"), dict):
            user.pop("country", None)
        now = self._now()
        doc: dict[str, Any] = {
            "version": ACCOUNT_VERSION,
            "imported_at": now,
            "source": "amaran-desktop-user-json",
            "user": user,
            "openapi": openapi,
        }
        if token:
            doc["session"] = {
                "token": token,
                "source": "desktop-user-json",
                "updated_at": now,
            }
        self._write_doc(doc)
        return {
            "imported": True,
            "source": "amaran-desktop-user-json",
            "user": self._safe_user(user, openapi=openapi),
            "token_imported": bool(token),
            "openapi_configured": bool(self._optional_token(openapi.get("key"))),
            "session": {"present": bool(token)},
            "capabilities": dict(_CLOUD_CAPABILITIES),
            "imported_at": now,
        }

    # -- login / code / refresh / logout --------------------------------

    async def _login_password(self, args: Mapping[str, Any]) -> dict[str, Any]:
        account, is_phone = self._login_identity(args)
        password = args.get("password")
        if not self._valid_password(password):
            raise AccountError("invalid_argument", "password is required.")
        doc = self._load_doc()
        region = self._region_from_args(args, doc)
        client = self._client(region)
        data = await self._call_vendor(
            client.login_with_password(
                account,
                password,
                area=region,
                is_phone=is_phone,
            ),
            "account.login",
        )
        return self._save_login(doc, data, region=region, source="password")

    async def _login_code(self, args: Mapping[str, Any]) -> dict[str, Any]:
        request_code = args.get("request", args.get("send", False))
        if request_code not in (True, False):
            raise AccountError("invalid_argument", "request must be a boolean")
        account, is_phone = self._login_identity(args)
        if request_code:
            purpose = args.get("purpose", "login")
            if purpose not in {"login", "register", "reset"}:
                raise AccountError("invalid_argument", "purpose is invalid.")
            doc = self._load_doc()
            region = self._region_from_args(args, doc)
            client = self._client(region)
            await self._call_vendor(
                client.get_verification_code(
                    account,
                    is_phone=is_phone,
                    purpose=purpose,
                ),
                "account.code",
            )
            return {
                "code_requested": True,
                "purpose": purpose,
                "delivery": "phone" if is_phone else "email",
            }
        code = args.get("code", args.get("verification_code"))
        if not self._valid_code(code):
            raise AccountError("invalid_argument", "verification code is required.")
        doc = self._load_doc()
        region = self._region_from_args(args, doc)
        client = self._client(region)
        data = await self._call_vendor(
            client.login_with_code(
                account,
                code,
                area=region,
                is_phone=is_phone,
            ),
            "account.code",
        )
        return self._save_login(doc, data, region=region, source="code")

    async def _refresh(self) -> dict[str, Any]:
        doc = self._load_doc()
        token, region = self._require_session(doc)
        client = self._client(region)
        data = await self._call_vendor(
            client.refresh_session(token=token),
            "account.refresh",
        )
        if not isinstance(data, dict):
            raise AccountError(
                "vendor_schema_error",
                "The vendor returned an unexpected session response.",
            )
        new_token = self._optional_token(data.get("token"))
        if not new_token:
            raise AccountError(
                "vendor_schema_error",
                "The vendor did not return a usable session.",
            )
        session = dict(doc.get("session") or {})
        session.update(
            token=new_token,
            source="refresh",
            updated_at=self._now(),
        )
        if data.get("expire_time") is not None:
            session["expire_time"] = data.get("expire_time")
        doc["session"] = session
        self._write_doc(doc)
        return {
            "signed_in": True,
            "user": self._safe_user(
                self._doc_user(doc),
                openapi=doc.get("openapi") if isinstance(doc.get("openapi"), Mapping) else None,
            ),
            "session": {"present": True, "source": "refresh"},
            "refreshed": True,
            "capabilities": dict(_CLOUD_CAPABILITIES),
        }

    async def _logout(self, args: Mapping[str, Any]) -> dict[str, Any]:
        clear_identity = args.get("clear_identity", False)
        if not isinstance(clear_identity, bool):
            raise AccountError("invalid_argument", "clear_identity must be a boolean")
        raw_removed = self._remove_snapshot()
        doc = self._load_doc()
        if not doc:
            return {
                "configured": False,
                "signed_in": False,
                "identity_retained": False,
                "raw_removed": raw_removed,
                "capabilities": dict(_CLOUD_CAPABILITIES),
            }
        if clear_identity:
            try:
                self.account_path.unlink()
            except FileNotFoundError:
                pass
            return {
                "configured": False,
                "signed_in": False,
                "identity_retained": False,
                "raw_removed": raw_removed,
                "capabilities": dict(_CLOUD_CAPABILITIES),
            }
        doc.pop("session", None)
        doc["openapi"] = {}
        doc["logged_out_at"] = self._now()
        self._write_doc(doc)
        return {
            "configured": True,
            "signed_in": False,
            "identity_retained": True,
            "raw_removed": raw_removed,
            "user": self._safe_user(
                self._doc_user(doc),
                openapi=doc.get("openapi") if isinstance(doc.get("openapi"), Mapping) else None,
            ),
            "capabilities": dict(_CLOUD_CAPABILITIES),
        }

    # -- cloud reads -----------------------------------------------------

    async def _cloud_import_list(self) -> dict[str, Any]:
        doc = self._load_doc()
        token, region = self._require_session(doc)
        client = self._client(region)
        importable = await self._call_vendor(
            client.get_importable(token=token),
            "cloud.import_list",
        )
        files = await self._call_vendor(
            client.get_import_mesh_files(token=token),
            "cloud.import_list",
        )
        return self._summarize_importable(importable, files)

    async def _cloud_sync_pull(self, args: Mapping[str, Any]) -> dict[str, Any]:
        doc = self._load_doc()
        token, region = self._require_session(doc)
        timestamps: dict[str, int] = {}
        for key in AGGREGATE_UPDATE_TIME_KEYS:
            raw = args.get(key, 0)
            if isinstance(raw, bool):
                raise AccountError("invalid_argument", f"{key} must be an integer.")
            try:
                value = int(raw)
            except (TypeError, ValueError):
                raise AccountError("invalid_argument", f"{key} must be an integer.") from None
            if value < 0:
                raise AccountError("invalid_argument", f"{key} must be non-negative.")
            timestamps[key] = value
        store_raw = args.get("store_raw", False)
        if not isinstance(store_raw, bool):
            raise AccountError("invalid_argument", "store_raw must be a boolean")
        client = self._client(region)
        payload = await self._call_vendor(
            client.aggregate_snapshot(token=token, **timestamps),
            "cloud.sync_pull",
        )
        if not isinstance(payload, dict):
            raise AccountError(
                "vendor_schema_error",
                "The vendor returned an unexpected sync payload.",
            )
        summary = self._summarize_cloud(payload)
        stored = False
        if store_raw:
            self._atomic_write_json(self.snapshot_path, payload, _MAX_SNAPSHOT_BYTES)
            stored = True
        summary["raw_stored"] = stored
        summary["capabilities"] = dict(_CLOUD_CAPABILITIES)
        summary["unsupported_writes"] = {
            "cloud.sync_push": "unsupported: per-item pack/sync schema not frozen",
            "cloud.import_confirm": "unsupported: import confirmation is a vendor write",
        }
        return summary

    # -- summaries -------------------------------------------------------

    def _status_result(
        self,
        doc: Mapping[str, Any],
        *,
        verified: bool,
        verified_data: Mapping[str, Any] | None = None,
    ) -> dict[str, Any]:
        user = self._doc_user(doc)
        token = self._doc_token(doc)
        session = doc.get("session")
        safe_session = {
            "present": bool(token),
            "source": str(session.get("source", "")) if isinstance(session, Mapping) else "",
            "updated_at": str(session.get("updated_at", "")) if isinstance(session, Mapping) else "",
        }
        result = {
            "configured": True,
            "signed_in": bool(token),
            "user": self._safe_user(
                user,
                verified_data,
                doc.get("openapi") if isinstance(doc.get("openapi"), Mapping) else None,
            ),
            "session": safe_session,
            "verified": verified,
            "imported_at": str(doc.get("imported_at", "")),
            "capabilities": dict(_CLOUD_CAPABILITIES),
        }
        if verified:
            result["verified_at"] = self._now()
        return result

    def _safe_user(
        self,
        user: Mapping[str, Any],
        verified_data: Mapping[str, Any] | None = None,
        openapi: Mapping[str, Any] | None = None,
    ) -> dict[str, Any]:
        verified = verified_data if isinstance(verified_data, Mapping) else {}
        first = self._safe_text(verified.get("first_name")) or self._safe_text(user.get("first_name"))
        last = self._safe_text(verified.get("last_name")) or self._safe_text(user.get("last_name"))
        email = self._safe_text(verified.get("email")) or self._safe_text(user.get("email"))
        phone = self._safe_text(verified.get("phone_number")) or self._safe_text(user.get("phone"))
        country = user.get("country") if isinstance(user.get("country"), Mapping) else {}
        display = " ".join(part for part in (first, last) if part).strip()
        if not display:
            display = "Account"
        gender = self._safe_text(verified.get("gender")) or self._safe_text(user.get("gender"))
        occupation = self._safe_text(verified.get("occupation")) or self._safe_text(user.get("occupations"))
        language = self._safe_text(user.get("language"))
        if not isinstance(openapi, Mapping):
            openapi = user.get("openapi") if isinstance(user.get("openapi"), Mapping) else {}
        return {
            "id": user.get("id") if user.get("id") is not None else verified.get("id"),
            "display_name": display,
            "first_name": first,
            "last_name": last,
            "email_masked": self._mask_email(email),
            "phone_present": bool(phone),
            "country": {
                "id": country.get("id"),
                "chinese_name": self._safe_text(country.get("chinese_name")),
                "english_name": self._safe_text(country.get("english_name")),
                "region": self._region_from_user(user),
            },
            "language": language,
            "gender": gender,
            "occupation": occupation,
            "avatar_present": bool(user.get("avatar") or user.get("head_img") or verified.get("avatar")),
            "openapi": {
                "status": openapi.get("status"),
                "configured": bool(self._optional_token(openapi.get("key"))),
            },
        }

    def _summarize_importable(self, importable: Any, files: Any) -> dict[str, Any]:
        if not isinstance(importable, Mapping) or "importable" not in importable:
            raise AccountError(
                "vendor_schema_error",
                "The vendor returned an unexpected import list.",
            )
        value = importable.get("importable")
        file_list = list(files) if isinstance(files, (list, tuple)) else []
        safe_files: list[dict[str, Any]] = []
        deleted = 0
        for item in file_list:
            is_delete = getattr(item, "is_delete", None)
            if is_delete not in (None, 0, False, "0", "false", "False"):
                deleted += 1
                continue
            scenes = getattr(item, "mesh_scenes", None)
            safe_files.append({
                "mesh_file_id": getattr(item, "mesh_file_id", None),
                "mesh_file_name": self._safe_text(getattr(item, "mesh_file_name", "")),
                "mesh_file_size": getattr(item, "mesh_file_size", 0),
                "scene_count": len(scenes) if isinstance(scenes, (list, tuple, dict)) else None,
            })
        return {
            "importable": self._describe_value(value),
            "mesh_file_count": len(file_list),
            "deleted_count": deleted,
            "mesh_files": safe_files,
            "fieldnames": [
                "mesh_file_id",
                "mesh_file_name",
                "mesh_file_path",
                "mesh_file_size",
                "fk_user_id",
                "is_delete",
                "mesh_scenes",
            ],
            "paths_returned": False,
            "capabilities": dict(_CLOUD_CAPABILITIES),
            "unsupported_writes": {
                "cloud.import_confirm": "unsupported: import confirmation is a vendor write",
            },
        }

    def _summarize_cloud(self, payload: Mapping[str, Any]) -> dict[str, Any]:
        top_level = sorted(str(key) for key in payload.keys())
        counts: dict[str, Any] = {}
        fieldnames: dict[str, Any] = {}
        item_types: dict[str, Any] = {}
        conflict_envelopes: list[str] = []
        for key, value in payload.items():
            name = str(key)
            if isinstance(value, Mapping) and (
                "existing" in value or "deleted" in value
            ):
                conflict_envelopes.append(name)
                existing = value.get("existing")
                deleted = value.get("deleted")
                counts[name] = {
                    "existing": len(existing) if isinstance(existing, list) else None,
                    "deleted": len(deleted) if isinstance(deleted, list) else None,
                }
                fieldnames[name] = {
                    "existing": self._item_fields(existing),
                    "deleted": self._item_fields(deleted),
                }
                item_types[name] = {
                    "existing": self._item_types(existing),
                    "deleted": self._item_types(deleted),
                }
            elif isinstance(value, list):
                counts[name] = len(value)
                fieldnames[name] = self._item_fields(value)
                item_types[name] = self._item_types(value)
            elif isinstance(value, Mapping):
                counts[name] = len(value)
                fieldnames[name] = sorted(str(field) for field in value.keys())
                item_types[name] = ["object"]
            else:
                counts[name] = None
                fieldnames[name] = []
                item_types[name] = [type(value).__name__]
        return {
            "read": True,
            "top_level_keys": top_level,
            "conflict_envelopes": conflict_envelopes,
            "counts": counts,
            "fieldnames": fieldnames,
            "item_types": item_types,
        }

    @staticmethod
    def _item_fields(value: Any) -> list[str]:
        fields: set[str] = set()
        if isinstance(value, list):
            for item in value:
                if isinstance(item, Mapping):
                    fields.update(str(key) for key in item.keys())
        return sorted(fields)

    @staticmethod
    def _item_types(value: Any) -> list[str]:
        if isinstance(value, list):
            return sorted({type(item).__name__ for item in value})
        return [type(value).__name__]

    @staticmethod
    def _describe_value(value: Any) -> dict[str, Any]:
        if isinstance(value, list):
            fields: set[str] = set()
            for item in value:
                if isinstance(item, Mapping):
                    fields.update(str(key) for key in item.keys())
            return {"type": "list", "count": len(value), "fieldnames": sorted(fields)}
        if isinstance(value, Mapping):
            return {
                "type": "object",
                "count": len(value),
                "fieldnames": sorted(str(key) for key in value.keys()),
            }
        return {"type": type(value).__name__, "count": None, "fieldnames": []}

    # -- private persistence --------------------------------------------

    def _load_doc(self) -> dict[str, Any]:
        if not self.account_path.exists():
            return {}
        data = self._read_private_json(self.account_path, _MAX_ACCOUNT_BYTES)
        if not isinstance(data, dict):
            raise AccountError("account_corrupt", "Account data is not a JSON object.")
        version = data.get("version")
        if version is not None and version != ACCOUNT_VERSION:
            raise AccountError("account_version", "Account data uses an unsupported version.")
        return data

    def _write_doc(self, doc: Mapping[str, Any]) -> None:
        payload = dict(doc)
        payload["version"] = ACCOUNT_VERSION
        self._atomic_write_json(self.account_path, payload, _MAX_ACCOUNT_BYTES)

    def _read_private_json(self, path: Path, max_bytes: int) -> Any:
        try:
            info = path.stat()
        except OSError as exc:
            raise AccountError("account_unavailable", "Account data could not be read.") from exc
        if not stat.S_ISREG(info.st_mode):
            raise AccountError("account_unreadable", "Account data is not a regular file.")
        if stat.S_IMODE(info.st_mode) & 0o077:
            raise AccountError(
                "account_permissions",
                "Account data must be private (mode 0600).",
            )
        if info.st_size > max_bytes:
            raise AccountError("account_too_large", "Account data is too large.")
        try:
            with path.open("rb") as handle:
                raw = handle.read(max_bytes + 1)
        except OSError as exc:
            raise AccountError("account_unavailable", "Account data could not be read.") from exc
        if len(raw) > max_bytes:
            raise AccountError("account_too_large", "Account data is too large.")
        try:
            return json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise AccountError("account_corrupt", "Account data is not valid JSON.") from exc

    def _read_json_file(self, path: Path, max_bytes: int) -> Any:
        try:
            info = path.stat()
        except OSError as exc:
            raise AccountError("source_missing", "The desktop account file was not found.") from exc
        if not stat.S_ISREG(info.st_mode):
            raise AccountError("source_invalid", "The desktop account file is not a regular file.")
        if info.st_size > max_bytes:
            raise AccountError("source_too_large", "The desktop account file is too large.")
        try:
            with path.open("rb") as handle:
                raw = handle.read(max_bytes + 1)
        except OSError as exc:
            raise AccountError("source_unreadable", "The desktop account file could not be read.") from exc
        if len(raw) > max_bytes:
            raise AccountError("source_too_large", "The desktop account file is too large.")
        try:
            return json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise AccountError("source_invalid", "The desktop account file is not valid JSON.") from exc

    def _atomic_write_json(self, path: Path, value: Any, max_bytes: int) -> None:
        try:
            blob = json.dumps(
                value,
                ensure_ascii=False,
                allow_nan=False,
                sort_keys=True,
                separators=(",", ":"),
            ).encode("utf-8")
        except (TypeError, ValueError) as exc:
            raise AccountError("account_invalid", "Account data is not JSON-safe.") from exc
        if len(blob) > max_bytes:
            raise AccountError("account_too_large", "Account data is too large.")
        if not self._private_location_allowed(self.home, path):
            raise AccountError(
                "unsafe_home",
                "Account data must be in a private directory or an explicitly "
                "gitignored runtime path.",
            )
        try:
            self.home.mkdir(parents=True, exist_ok=True, mode=0o700)
            if not self.home.is_dir():
                raise OSError("not a directory")
            os.chmod(self.home, 0o700)
        except OSError as exc:
            raise AccountError("account_unavailable", "The account directory could not be prepared.") from exc
        temp_path: Path | None = None
        try:
            fd, raw_temp = tempfile.mkstemp(prefix=".account-", dir=self.home)
            temp_path = Path(raw_temp)
            os.fchmod(fd, 0o600)
            with os.fdopen(fd, "wb") as handle:
                handle.write(blob)
                handle.flush()
                os.fsync(handle.fileno())
            os.replace(temp_path, path)
            temp_path = None
            os.chmod(path, 0o600)
        except OSError as exc:
            raise AccountError("account_write_failed", "Account data could not be saved.") from exc
        finally:
            if temp_path is not None:
                try:
                    temp_path.unlink()
                except OSError:
                    pass

    @staticmethod
    def _git_root(path: Path) -> Path | None:
        try:
            resolved = path.resolve(strict=False)
        except OSError:
            resolved = path
        for parent in (resolved, *resolved.parents):
            if (parent / ".git").exists():
                return parent
        return None

    @classmethod
    def _private_location_allowed(cls, home: Path, target: Path) -> bool:
        root = cls._git_root(home)
        if root is None:
            return True
        # Inside a worktree, the runtime directory and the exact file must both
        # be ignored by the repository. This is checked read-only; account.py
        # never edits .gitignore.
        return cls._gitignored(root, home) and cls._gitignored(root, target)

    @staticmethod
    def _gitignored(root: Path, path: Path) -> bool:
        try:
            result = subprocess.run(
                ["git", "-C", str(root), "check-ignore", "-q", "--", str(path)],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=2,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return False
        return result.returncode == 0

    def _remove_snapshot(self) -> bool:
        try:
            self.snapshot_path.unlink()
            return True
        except FileNotFoundError:
            return False
        except OSError:
            return False

    # -- validation / mapping -------------------------------------------

    def _doc_user(self, doc: Mapping[str, Any]) -> dict[str, Any]:
        user = doc.get("user")
        if not isinstance(user, dict):
            raise AccountError("account_corrupt", "Account identity data is missing.")
        return user

    @staticmethod
    def _doc_token(doc: Mapping[str, Any]) -> str | None:
        session = doc.get("session")
        if not isinstance(session, Mapping):
            return None
        return AccountManager._optional_token(session.get("token"))

    def _require_session(self, doc: Mapping[str, Any]) -> tuple[str, int]:
        if not doc:
            raise AccountError("not_signed_in", "No account is configured.")
        token = self._doc_token(doc)
        if not token:
            raise AccountError("not_signed_in", "No vendor session is available.")
        region = self._region_from_user(self._doc_user(doc))
        if region is None:
            raise AccountError(
                "region_missing",
                "The account has no valid vendor region; re-import the desktop account.",
            )
        return token, region

    def _region_from_user(self, user: Mapping[str, Any]) -> int | None:
        country = user.get("country")
        if not isinstance(country, Mapping):
            return None
        return self._region_value(country.get("region"))

    def _region_from_args(self, args: Mapping[str, Any], doc: Mapping[str, Any] | None) -> int:
        raw: Any = args.get("region")
        if raw is None:
            raw = args.get("area")
        if raw is None:
            raw = args.get("country_region")
        if raw is None:
            country = args.get("country")
            if isinstance(country, Mapping):
                raw = country.get("region")
        if raw is None and doc:
            raw = self._region_from_user(self._doc_user(doc))
        region = self._region_value(raw)
        if region is None:
            raise AccountError(
                "region_missing",
                "A vendor region (1, 2 or 3) is required.",
            )
        return region

    @staticmethod
    def _region_value(value: Any) -> int | None:
        if isinstance(value, bool):
            return None
        if isinstance(value, str):
            value = value.strip()
            if not value.isdigit():
                return None
        try:
            parsed = int(value)
        except (TypeError, ValueError):
            return None
        return parsed if parsed in {1, 2, 3} else None

    def _login_identity(self, args: Mapping[str, Any]) -> tuple[str, bool]:
        is_phone = args.get("is_phone", False)
        if not isinstance(is_phone, bool):
            raise AccountError("invalid_argument", "is_phone must be a boolean")
        if is_phone:
            value = args.get("phone", args.get("account"))
        else:
            value = args.get("account", args.get("email"))
        if not isinstance(value, str):
            raise AccountError("invalid_argument", "account is required.")
        value = value.strip()
        if not value or len(value) > _MAX_ACCOUNT:
            raise AccountError("invalid_argument", "account is invalid.")
        if any(ord(ch) < 32 or ord(ch) == 127 for ch in value):
            raise AccountError("invalid_argument", "account is invalid.")
        return value, is_phone

    def _save_login(
        self,
        doc: Mapping[str, Any],
        data: Any,
        *,
        region: int,
        source: str,
    ) -> dict[str, Any]:
        if not isinstance(data, dict):
            raise AccountError(
                "vendor_schema_error",
                "The vendor returned an unexpected login response.",
            )
        token = self._optional_token(data.get("token"))
        if not token:
            raise AccountError(
                "vendor_schema_error",
                "The vendor did not return a usable session.",
            )
        user_info = data.get("user_info")
        user = (
            {
                key: value
                for key, value in user_info.items()
                if key not in {"token", "openapi", "password", "key"}
            }
            if isinstance(user_info, Mapping)
            else {}
        )
        if not isinstance(user.get("country"), Mapping):
            user["country"] = {"region": region}
        existing = doc.get("user") if isinstance(doc.get("user"), Mapping) else {}
        if existing and not user:
            user = dict(existing)
        now = self._now()
        new_doc: dict[str, Any] = {
            "version": ACCOUNT_VERSION,
            "source": "vendor-login",
            "user": user,
            "session": {
                "token": token,
                "source": source,
                "updated_at": now,
            },
            "openapi": {},
        }
        if doc.get("imported_at"):
            new_doc["imported_at"] = doc.get("imported_at")
        if data.get("expire_time") is not None:
            new_doc["session"]["expire_time"] = data.get("expire_time")
        self._write_doc(new_doc)
        return {
            "signed_in": True,
            "user": self._safe_user(user),
            "session": {"present": True, "source": source},
            "capabilities": dict(_CLOUD_CAPABILITIES),
        }

    async def _call_vendor(self, awaitable: Any, operation: str) -> Any:
        try:
            return await awaitable
        except AccountError:
            raise
        except Exception as exc:
            raise self._map_vendor_error(exc, operation) from None

    @staticmethod
    def _map_vendor_error(exc: Exception, operation: str) -> AccountError:
        if isinstance(exc, VendorAuthRequired):
            return AccountError("not_signed_in", "No vendor session is available.")
        if isinstance(exc, VendorResponseError):
            code = getattr(exc, "code", None)
            message = str(getattr(exc, "message", "") or "").casefold()
            if code in (40001, 40002, 40003, 20001, 401, 403) or "token" in message or "expired" in message:
                return AccountError(
                    "token_expired",
                    "The saved vendor session was rejected; sign in again. "
                    "No automatic refresh was attempted.",
                )
            detail = f" (code {code})" if isinstance(code, int) else ""
            return AccountError(
                "vendor_rejected",
                "The vendor rejected the account request" + detail + ".",
            )
        if isinstance(exc, VendorHTTPError):
            if getattr(exc, "status", None) in (401, 403):
                return AccountError(
                    "token_expired",
                    "The saved vendor session was rejected; sign in again. "
                    "No automatic refresh was attempted.",
                )
            return AccountError(
                "vendor_unavailable",
                "The vendor account service returned an error.",
            )
        if isinstance(exc, VendorNetworkError):
            return AccountError(
                "vendor_unavailable",
                "The vendor account service could not be reached.",
            )
        if isinstance(exc, VendorConfigurationError):
            return AccountError("invalid_argument", "The account request is invalid.")
        if isinstance(exc, VendorSchemaError):
            return AccountError(
                "vendor_schema_error",
                "The vendor returned an unexpected account response.",
            )
        if isinstance(exc, VendorUnsupported):
            return AccountError(
                "unsupported",
                "This cloud operation is not supported.",
            )
        if isinstance(exc, VendorError):
            return AccountError("vendor_error", "The vendor account request failed.")
        return AccountError("account_error", "The account operation failed.")

    def _client(self, region: int) -> VendorClient:
        try:
            return VendorClient(region=region)
        except VendorError:
            raise AccountError(
                "account_configuration",
                "The account vendor client could not be configured.",
            ) from None

    @staticmethod
    def _optional_token(value: Any) -> str | None:
        if not isinstance(value, str):
            return None
        value = value.strip()
        if not value or len(value) > _MAX_TOKEN:
            return None
        if "\x00" in value or "\n" in value or "\r" in value:
            return None
        return value

    @staticmethod
    def _valid_password(value: Any) -> bool:
        return isinstance(value, str) and 0 < len(value) <= 512 and "\x00" not in value

    @staticmethod
    def _valid_code(value: Any) -> bool:
        return (
            isinstance(value, str)
            and 0 < len(value.strip()) <= 64
            and not any(ord(ch) < 32 or ord(ch) == 127 for ch in value)
        )

    @staticmethod
    def _safe_text(value: Any) -> str:
        if not isinstance(value, str):
            return ""
        value = value.strip()
        return value[:_MAX_NAME]

    @staticmethod
    def _mask_email(value: str) -> str:
        if not isinstance(value, str) or "@" not in value:
            return ""
        local, domain = value.split("@", 1)
        if not domain or any(ord(ch) < 32 or ord(ch) == 127 for ch in value):
            return ""
        if len(local) <= 1:
            masked_local = "***"
        else:
            masked_local = local[0] + "***"
        return masked_local + "@" + domain

    @staticmethod
    def _now() -> str:
        return datetime.now(timezone.utc).isoformat()
