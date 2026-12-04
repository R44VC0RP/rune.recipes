"""Vendor HTTP client for amaran/Sidus Link services.

This module is deliberately standalone: it does not import the desktop app, the
SDK bridge, the BLE transport, or any local database. Credentials are never
stored on a client instance; every authenticated call takes an explicit
token keyword argument from its caller.

Evidence used for the contract below
------------------------------------
Installed binary /Applications/amaran Desktop.app/Contents/MacOS/amaran Desktop
(Nuitka build, app version 1.0.41):

* env.py constants:
  AMERICA_BASE_URL=https://us.sidus.link/,
  EUROPE_BASE_URL=https://eu.sidus.link/,
  CHINA_BASE_URL=https://cn.sidus.link/,
  GLOBAL_BASE_URL=https://gs.sidus.link/,
  AMARAN_ROUTER=amaran, USER_ROUTER=uc/,
  GLOBAL_SERVICE_ROUTER=gs/.
* infra/network/firmware_api.py:
  GET posixpath.join(GLOBAL_BASE_URL, GLOBAL_SERVICE_ROUTER,
  "product/hardware_firmware/") with query keys uuid_ascii_code,
  ctr_hardware_version, dr_hardware_version, ble_hardware_version,
  language_mark. The same module contains download_packet and resolves
  relative package paths against https://d8ao2pdw51vzz.cloudfront.net.
* infra/network/import_api.py: GET {regional}/amaran/mesh/importable,
  GET {regional}/amaran/mesh/importFileList and
  POST {regional}/amaran/mesh/importConfirm with JSON key mesh_file_id;
  every call carries the token header.
* infra/network/mesh_api.py: GET {regional}/amaran/mesh/query with
  update_time; POST /mesh/add, /mesh/modify and /mesh/delete exist but their
  write bodies were not fully recoverable.
* infra/network/aggregate_api.py: GET {regional}/amaran/pack/query with the
  nine *_update_time parameters listed in AGGREGATE_UPDATE_TIME_KEYS;
  /pack/fixtureReplace is a write path whose body is not implemented here;
  /pack/sync's root body is implemented as the caller's parameters mapping.
* infra/network/account_api.py: regional account routes /uc/user/login,
  /uc/user/loginByCode, /uc/user/getVerificationCode, /uc/user/getRegisterCode,
  /uc/user/getResetCode, /uc/user/getUserInfo, /uc/user/refreshToken. The live
  server's validation errors confirm the PascalCase request fields Area, Email,
  PhoneNumber, Password and VerificationCode.
* config/country_region_data.json: regionId is 1 (America), 2 (Europe) or 3
  (China). AccountApi._change_base_url maps those to the three regional hosts;
  gs.sidus.link does not serve the uc or amaran routers (verified live: nginx
  404), so regional operations require a region.

Live read-only verification (2026-11-28, no account):
  GET https://gs.sidus.link/gs/product/hardware_firmware/?... returned the
  documented fields, including live-only additions bt_firmware_*, rf_firmware_*
  and absolute *_firmware_url_entire values. A missing record returns JSON with
  status: 400 and msg: record not found; malformed identifiers return plain text
  "invalid parameter: UUIDASCIICode". Unauthenticated requests to /amaran/... on
  us/eu/cn returned code: 40002 (token required), proving those paths without
  logging in.

One authorized authenticated get_user_info read (2026-11-28) returned
code=20000, msg=success and a profile data object. The binary's get_user_info
path compares the response code to ApiStatusCode.Success, so that success value
is 20000; firmware responses separately use status=200. Both are accepted.

Scope and unresolved areas
--------------------------
* Firmware lookup, model/version checks, secure download and safe archive
  extraction are complete for the observed schema.
* Import lookup/confirm and read-only mesh/aggregate sync are implemented.
* Account login (password/code), verification-code requests, user-info
  retrieval and session refresh are implemented. The refresh call is POST
  /uc/user/refreshToken with the token header and no request body, matching the
  concrete AccountApi.refresh_token function's single one-key headers dict.
* The aggregate pack/sync root body is implemented: AggregateApi.push_force
  sends the caller's parameters mapping directly as JSON with the token header,
  not wrapped in a data/parameters object. Per-item sync serialization is not
  synthesized; the caller supplies the mapping the app's SyncService builds.
* Other sync writes (mesh/add, mesh/modify, mesh/delete,
  pack/fixtureReplace) remain documented but unimplemented because their
  request bodies were not fully recovered.
* This client never flashes hardware, never calls the SDK and never persists
  tokens or mesh keys.
"""

from __future__ import annotations

import asyncio
import hashlib
import json
import os
import re
import shutil
import stat
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from dataclasses import dataclass, field
from enum import IntEnum
from pathlib import Path, PurePosixPath
from typing import Any, Mapping

__all__ = [
    "AGGREGATE_UPDATE_TIME_KEYS",
    "AMARAN_ROUTER",
    "AMERICA_BASE_URL",
    "CHINA_BASE_URL",
    "EUROPE_BASE_URL",
    "FIRMWARE_CDN_BASE",
    "FIRMWARE_COMPONENT_KINDS",
    "FIRMWARE_INFO_URL",
    "GLOBAL_BASE_URL",
    "GLOBAL_SERVICE_ROUTER",
    "PROVEN_ENDPOINTS",
    "REGION_BASE_URLS",
    "Region",
    "UNRESOLVED_ENDPOINTS",
    "USER_ROUTER",
    "FirmwareArtifact",
    "FirmwareCheckResult",
    "FirmwareComponent",
    "FirmwareComponentCheck",
    "FirmwareInfo",
    "MeshImportFile",
    "VendorAuthRequired",
    "VendorClient",
    "VendorConfigurationError",
    "VendorDownloadError",
    "VendorError",
    "VendorHTTPError",
    "VendorNetworkError",
    "VendorNoFirmware",
    "VendorResponseError",
    "VendorSchemaError",
    "VendorUnsupported",
    "VendorURLRejected",
    "compare_versions",
    "evaluate_firmware",
    "normalize_region",
    "regional_base_url",
    "resolve_firmware_url",
]

# ---------------------------------------------------------------------------
# Constants recovered from the installed app
# ---------------------------------------------------------------------------

# Firmware responses use status=200; account/aggregate responses use
# ApiStatusCode.Success=20000 (observed live as code 20000, msg 成功 with data).
HTTP_SUCCESS = 200
API_SUCCESS = 20000
VENDOR_SUCCESS_CODES = frozenset({HTTP_SUCCESS, API_SUCCESS})

GLOBAL_BASE_URL = "https://gs.sidus.link/"
AMERICA_BASE_URL = "https://us.sidus.link/"
EUROPE_BASE_URL = "https://eu.sidus.link/"
CHINA_BASE_URL = "https://cn.sidus.link/"

AMARAN_ROUTER = "amaran"
USER_ROUTER = "uc"
GLOBAL_SERVICE_ROUTER = "gs/"

FIRMWARE_INFO_PATH = GLOBAL_SERVICE_ROUTER + "product/hardware_firmware/"
FIRMWARE_INFO_URL = urllib.parse.urljoin(GLOBAL_BASE_URL, FIRMWARE_INFO_PATH)

# FirmwareService.download_package resolves relative package paths against this
# host before handing the URL to Downloader.download().
FIRMWARE_CDN_BASE = "https://d8ao2pdw51vzz.cloudfront.net/"

REGION_BASE_URLS = {
    1: AMERICA_BASE_URL,
    2: EUROPE_BASE_URL,
    3: CHINA_BASE_URL,
}

FIRMWARE_COMPONENT_KINDS = ("ctr", "dr", "ble", "bt", "rf")

AGGREGATE_UPDATE_TIME_KEYS = (
    "mesh_update_time",
    "fixture_update_time",
    "scene_update_time",
    "group_update_time",
    "quickshot_update_time",
    "preset_update_time",
    "scene_detail_update_time",
    "group_detail_update_time",
    "quickshot_detail_update_time",
)

_IMPORTABLE_PATH = AMARAN_ROUTER + "/mesh/importable"
_IMPORT_FILE_LIST_PATH = AMARAN_ROUTER + "/mesh/importFileList"
_IMPORT_CONFIRM_PATH = AMARAN_ROUTER + "/mesh/importConfirm"
_MESH_QUERY_PATH = AMARAN_ROUTER + "/mesh/query"
_AGGREGATE_QUERY_PATH = AMARAN_ROUTER + "/pack/query"
_PACK_SYNC_PATH = AMARAN_ROUTER + "/pack/sync"

_ACCOUNT_PATHS = {
    "login": USER_ROUTER + "/user/login",
    "login_by_code": USER_ROUTER + "/user/loginByCode",
    "verification_login": USER_ROUTER + "/user/getVerificationCode",
    "verification_register": USER_ROUTER + "/user/getRegisterCode",
    "verification_reset": USER_ROUTER + "/user/getResetCode",
    "user_info": USER_ROUTER + "/user/getUserInfo",
    "refresh": USER_ROUTER + "/user/refreshToken",
}

# Documentation for the endpoint contract. Values are
# (method, path or absolute URL, request shape, response data shape / notes).
PROVEN_ENDPOINTS = {
    "firmware.info": (
        "GET",
        FIRMWARE_INFO_URL,
        "query: uuid_ascii_code, ctr_hardware_version, dr_hardware_version, "
        "ble_hardware_version, language_mark",
        "data: uuid/product metadata + ctr/dr/ble/bt/rf firmware version, "
        "size, url, url_entire, updated_time, detail",
    ),
    "import.list": (
        "GET",
        "{regional}/" + _IMPORTABLE_PATH,
        "header: token",
        "data.importable (server-defined; returned unmodified)",
    ),
    "import.files": (
        "GET",
        "{regional}/" + _IMPORT_FILE_LIST_PATH,
        "header: token",
        "data: list of mesh_file_id, mesh_file_name, mesh_file_path, "
        "mesh_file_size, fk_user_id, is_delete, mesh_scenes",
    ),
    "import.confirm": (
        "POST",
        "{regional}/" + _IMPORT_CONFIRM_PATH,
        "header: token; JSON: mesh_file_id",
        "data: server response; does not assert local import completion",
    ),
    "sync.mesh.read": (
        "GET",
        "{regional}/" + _MESH_QUERY_PATH,
        "header: token; query: update_time",
        "data: deleted, existing",
    ),
    "sync.aggregate.read": (
        "GET",
        "{regional}/" + _AGGREGATE_QUERY_PATH,
        "header: token; query: " + ", ".join(AGGREGATE_UPDATE_TIME_KEYS),
        "data: fixtures, meshes, groups, group_details, scenes, scene_details, "
        "quickshots, quickshot_details, presets",
    ),
    "sync.pack.write": (
        "POST",
        "{regional}/" + _PACK_SYNC_PATH,
        "header: token; JSON: the caller's parameters mapping sent verbatim",
        "data: PushForceResult; per-item schemas are not synthesized by this client",
    ),
    "account.login_password": (
        "POST",
        "{regional}/" + _ACCOUNT_PATHS["login"],
        "JSON: Area (string), Email or PhoneNumber, Password",
        "data: token, expire_time, user_info",
    ),
    "account.login_code": (
        "POST",
        "{regional}/" + _ACCOUNT_PATHS["login_by_code"],
        "JSON: Area (string), Email or PhoneNumber, VerificationCode",
        "data: token, expire_time, user_info",
    ),
    "account.verification_code": (
        "POST",
        "{regional}/uc/user/{getVerificationCode|getRegisterCode|getResetCode}",
        "JSON: Email or PhoneNumber",
        "data: server response",
    ),
    "account.user_info": (
        "GET",
        "{regional}/" + _ACCOUNT_PATHS["user_info"],
        "header: token",
        "data: user profile fields",
    ),
    "account.refresh": (
        "POST",
        "{regional}/" + _ACCOUNT_PATHS["refresh"],
        "header: token; no request body",
        "data: RefreshTokenBody (token, expire_time)",
    ),
}

UNRESOLVED_ENDPOINTS = {
    "sync.mesh.add": (
        "POST {regional}/amaran/mesh/add is proven, but the exact write body "
        "(mesh_uuid, upper, net_key, app_key, fixtures_ordered_list, "
        "scenes_ordered_list, update_time) was not runtime-verified."
    ),
    "sync.mesh.modify": (
        "POST {regional}/amaran/mesh/modify is proven; write body not verified."
    ),
    "sync.mesh.delete": (
        "POST {regional}/amaran/mesh/delete is proven; write body not verified."
    ),
    "sync.pack.item_schema": (
        "AggregateApi.push_force sends the caller's parameters mapping directly "
        "as the JSON body (token header only). The root collections come from "
        "the sync strategies, but the per-item serialization of every model was "
        "not fully recovered; this client does not invent it. Supply the same "
        "parameters mapping the app's SyncService builds, or capture one "
        "authenticated request body to freeze the item schemas."
    ),
    "sync.pack.fixture_replace": (
        "POST {regional}/amaran/pack/fixtureReplace is proven; request body "
        "not verified."
    ),
}

_ALLOWED_API_HOSTS = frozenset(
    {"gs.sidus.link", "us.sidus.link", "eu.sidus.link", "cn.sidus.link"}
)
# Only origins observed in the app's firmware/import download paths. No
# wildcard cloudfront host is accepted.
_ALLOWED_DOWNLOAD_HOSTS = frozenset(
    {
        "d8ao2pdw51vzz.cloudfront.net",
        "s3.sidus.link",
        "gs.sidus.link",
        "us.sidus.link",
        "eu.sidus.link",
        "cn.sidus.link",
    }
)

_VERSION_RE = re.compile(r"(\d+(?:\.\d+)*)")
_SAFE_NAME_RE = re.compile(r"[^A-Za-z0-9._-]+")
_UUID_RE = re.compile(r"^[A-Za-z0-9_-]{1,64}$")
_LANGUAGE_RE = re.compile(r"^[A-Za-z][A-Za-z_-]{1,15}$")
_WINDOWS_DRIVE_RE = re.compile(r"^[A-Za-z]:")

_LANGUAGE_ALIASES = {
    "en": "en",
    "en-us": "en",
    "en_us": "en",
    "english": "en",
    "zh-cn": "zh_cn",
    "zh_cn": "zh_cn",
    "zh-hans": "zh_cn",
    "simplifiedchinese": "zh_cn",
    "zh-tw": "zh_hk",
    "zh_tw": "zh_hk",
    "zh-hk": "zh_hk",
    "zh_hk": "zh_hk",
    "traditionalchinese": "zh_hk",
}

_VERSION_ALIASES = {
    "ctr": "ctr",
    "control": "ctr",
    "control_hardware_version": "ctr",
    "ctr_hardware_version": "ctr",
    "control_software_version": "ctr",
    "ctr_software_version": "ctr",
    "ctr_firmware_version": "ctr",
    "dr": "dr",
    "driver": "dr",
    "driver_hardware_version": "dr",
    "dr_hardware_version": "dr",
    "driver_software_version": "dr",
    "dr_software_version": "dr",
    "dr_firmware_version": "dr",
    "ble": "ble",
    "bluetooth": "ble",
    "ble_hardware_version": "ble",
    "ble_software_version": "ble",
    "ble_firmware_version": "ble",
    "bt": "bt",
    "bt_firmware_version": "bt",
    "rf": "rf",
    "rf_firmware_version": "rf",
}


# ---------------------------------------------------------------------------
# Errors
# ---------------------------------------------------------------------------


class VendorError(Exception):
    """Base class for all errors raised by this module."""


class VendorConfigurationError(VendorError):
    """The caller supplied an invalid or incomplete client configuration."""


class VendorAuthRequired(VendorError):
    """An authenticated operation was called without an explicit token."""


class VendorNetworkError(VendorError):
    """The vendor could not be reached, timed out, or returned a bad transport."""


class VendorHTTPError(VendorError):
    """The vendor returned a non-200 HTTP response."""

    def __init__(self, url: str, status: int, body: bytes = b""):
        self.url = url
        self.status = status
        self.body = body
        super().__init__(
            f"vendor HTTP {status} for {url}: {_snippet(body.decode('utf-8', 'replace'))}"
        )


class VendorResponseError(VendorError):
    """The vendor returned an envelope whose status/code was not successful."""

    def __init__(self, url: str, code: Any, message: str, data: Any = None):
        self.url = url
        self.code = code
        self.message = message
        self.data = data
        super().__init__(f"vendor API rejected {url} with code {code}: {message}")


class VendorSchemaError(VendorError):
    """A response or local value did not match the observed schema."""


class VendorURLRejected(VendorError):
    """A URL is not HTTPS on an allowlisted vendor origin."""


class VendorDownloadError(VendorError):
    """A download was truncated, too large, or failed verification."""


class VendorNoFirmware(VendorError):
    """The vendor did not publish a downloadable package for a component."""


class VendorUnsupported(VendorError):
    """The endpoint is known but its request contract is not proven."""

    def __init__(self, operation: str, detail: str):
        self.operation = operation
        self.detail = detail
        super().__init__(f"{operation} is not implemented: {detail}")


# ---------------------------------------------------------------------------
# Typed data
# ---------------------------------------------------------------------------


class Region(IntEnum):
    """Region ids from config/country_region_data.json and env.py."""

    AMERICA = 1
    EUROPE = 2
    CHINA = 3


@dataclass(frozen=True)
class FirmwareComponent:
    """One firmware component from the vendor response.

    kind is one of ctr, dr, ble, bt, rf. The request uses ctr/dr/ble;
    bt/rf are response-only fields observed from the live endpoint.
    """

    kind: str
    version: str
    size: int
    relative_url: str
    absolute_url: str
    updated_time: str
    detail: str
    download_url: str | None
    url_error: str | None = None

    @property
    def available(self) -> bool:
        """True when the vendor supplied a usable, allowlisted download URL."""

        return self.download_url is not None

    def to_dict(self) -> dict[str, Any]:
        return {
            "kind": self.kind,
            "version": self.version,
            "size": self.size,
            "relative_url": self.relative_url,
            "absolute_url": self.absolute_url,
            "updated_time": self.updated_time,
            "detail": self.detail,
            "download_url": self.download_url,
            "url_error": self.url_error,
            "available": self.available,
        }


@dataclass(frozen=True)
class FirmwareInfo:
    """Parsed FirmwareInfoResponse.data plus typed components."""

    uuid_ascii_code: str
    product_name: str
    offered_by: str
    product_released_date: str
    ota_downloads: int
    components: dict[str, FirmwareComponent]
    raw: dict[str, Any] = field(repr=False)

    def component(self, kind: str) -> FirmwareComponent:
        normalized = _normalize_component_kind(kind)
        try:
            return self.components[normalized]
        except KeyError:
            raise VendorSchemaError(
                f"firmware response has no component {normalized!r}; "
                f"known: {', '.join(sorted(self.components))}"
            ) from None

    def to_dict(self) -> dict[str, Any]:
        return {
            "uuid_ascii_code": self.uuid_ascii_code,
            "product_name": self.product_name,
            "offered_by": self.offered_by,
            "product_released_date": self.product_released_date,
            "ota_downloads": self.ota_downloads,
            "components": {
                name: component.to_dict()
                for name, component in self.components.items()
            },
        }


@dataclass(frozen=True)
class FirmwareComponentCheck:
    """Result of comparing one component's current version with the vendor."""

    kind: str
    current_version: str
    remote_version: str
    version_relation: str
    package_available: bool
    update_available: bool
    reason: str
    component: FirmwareComponent

    def to_dict(self) -> dict[str, Any]:
        return {
            "kind": self.kind,
            "current_version": self.current_version,
            "remote_version": self.remote_version,
            "version_relation": self.version_relation,
            "package_available": self.package_available,
            "update_available": self.update_available,
            "reason": self.reason,
            "component": self.component.to_dict(),
        }


@dataclass(frozen=True)
class FirmwareCheckResult:
    """Firmware lookup plus per-component availability/version checks.

    package_available means the vendor returned a usable package URL.
    update_available is stricter: the package is available and the numeric
    version comparison says it is newer. The live endpoint was observed
    returning a same-version rebuilt ctr package for a fixture already at that
    version, so package availability alone is never reported as an upgrade.
    """

    info: FirmwareInfo
    checks: tuple[FirmwareComponentCheck, ...]

    @property
    def any_package_available(self) -> bool:
        return any(check.package_available for check in self.checks)

    @property
    def any_update_available(self) -> bool:
        return any(check.update_available for check in self.checks)

    @property
    def newer_versions_available(self) -> bool:
        return self.any_update_available

    def to_dict(self) -> dict[str, Any]:
        return {
            "info": self.info.to_dict(),
            "checks": [check.to_dict() for check in self.checks],
            "any_package_available": self.any_package_available,
            "any_update_available": self.any_update_available,
            "newer_versions_available": self.newer_versions_available,
        }


@dataclass(frozen=True)
class FirmwareArtifact:
    """A downloaded firmware package and any safely extracted files."""

    primary: Path
    files: tuple[Path, ...]
    archive: Path | None
    sha256: str
    size: int
    content_type: str
    source_url: str
    kind: str
    version: str
    uuid_ascii_code: str

    def to_dict(self) -> dict[str, Any]:
        return {
            "primary": str(self.primary),
            "files": [str(path) for path in self.files],
            "archive": str(self.archive) if self.archive else None,
            "sha256": self.sha256,
            "size": self.size,
            "content_type": self.content_type,
            "source_url": self.source_url,
            "kind": self.kind,
            "version": self.version,
            "uuid_ascii_code": self.uuid_ascii_code,
        }


@dataclass(frozen=True)
class MeshImportFile:
    """One item from GET /amaran/mesh/importFileList."""

    mesh_file_id: Any
    mesh_file_name: str
    mesh_file_path: str
    mesh_file_size: int
    fk_user_id: Any
    is_delete: Any
    mesh_scenes: Any
    raw: dict[str, Any] = field(repr=False)

    def to_dict(self) -> dict[str, Any]:
        return {
            "mesh_file_id": self.mesh_file_id,
            "mesh_file_name": self.mesh_file_name,
            "mesh_file_path": self.mesh_file_path,
            "mesh_file_size": self.mesh_file_size,
            "fk_user_id": self.fk_user_id,
            "is_delete": self.is_delete,
            "mesh_scenes": self.mesh_scenes,
        }


# ---------------------------------------------------------------------------
# Small validators / helpers
# ---------------------------------------------------------------------------


def _snippet(text: str, limit: int = 300) -> str:
    text = " ".join(text.split())
    return text if len(text) <= limit else text[: limit - 1] + "..."


def _text(value: Any) -> str:
    return "" if value is None else str(value).strip()


def _as_int(value: Any, field_name: str) -> int:
    if isinstance(value, bool):
        raise VendorSchemaError(f"{field_name} must be an integer, got bool")
    try:
        return int(value)
    except (TypeError, ValueError):
        raise VendorSchemaError(
            f"{field_name} must be an integer, got {type(value).__name__}"
        ) from None


def _bounded_int(value: Any, field_name: str, *, minimum: int = 0) -> int:
    if isinstance(value, bool):
        raise VendorConfigurationError(f"{field_name} must be an integer")
    try:
        parsed = int(value)
    except (TypeError, ValueError):
        raise VendorConfigurationError(
            f"{field_name} must be an integer, got {type(value).__name__}"
        ) from None
    if parsed < minimum:
        raise VendorConfigurationError(
            f"{field_name} must be >= {minimum}, got {parsed}"
        )
    return parsed


def _validate_token(token: Any) -> str:
    if not isinstance(token, str) or not token:
        raise VendorAuthRequired(
            "this call requires an explicit token keyword argument; "
            "tokens are not stored on the client"
        )
    if len(token) > 8192 or "\x00" in token or "\n" in token or "\r" in token:
        raise VendorConfigurationError("token contains invalid characters")
    return token


def _validate_uuid(value: Any) -> str:
    if not isinstance(value, str):
        raise VendorConfigurationError("uuid_ascii_code must be a string")
    value = value.strip()
    if not _UUID_RE.fullmatch(value):
        raise VendorConfigurationError(
            "uuid_ascii_code must be 1-64 ASCII letters/digits/_/- "
            "(the app's fixture config uses values such as 00005)"
        )
    return value


def _validate_version(value: Any, field_name: str) -> str:
    if value is None:
        return ""
    if not isinstance(value, str):
        raise VendorConfigurationError(f"{field_name} must be a string")
    value = value.strip()
    if len(value) > 64:
        raise VendorConfigurationError(f"{field_name} is longer than 64 characters")
    if any(ord(ch) < 32 or ord(ch) == 127 for ch in value):
        raise VendorConfigurationError(
            f"{field_name} contains control characters"
        )
    return value


def _validate_hardware_version(value: Any, field_name: str) -> str:
    parsed = _validate_version(value, field_name)
    if not parsed:
        raise VendorConfigurationError(
            f"{field_name} is required; pass the fixture's reported hardware "
            "revision (use 0.0 only when the fixture really reports 0.0)"
        )
    return parsed


def _validate_language(value: Any) -> str:
    if not isinstance(value, str):
        raise VendorConfigurationError("language must be a string")
    lowered = value.strip().casefold()
    if lowered == "auto":
        raise VendorConfigurationError(
            "language='auto' is not resolved by this client; pass 'en', "
            "'zh_cn' or 'zh_hk' explicitly"
        )
    mapped = _LANGUAGE_ALIASES.get(lowered)
    if mapped:
        return mapped
    if not _LANGUAGE_RE.fullmatch(lowered):
        raise VendorConfigurationError(
            "language must look like en, zh_cn or zh_hk"
        )
    return lowered


def _validate_account_value(value: Any, field_name: str) -> str:
    if not isinstance(value, str):
        raise VendorConfigurationError(f"{field_name} must be a string")
    value = value.strip()
    if not value or len(value) > 256:
        raise VendorConfigurationError(
            f"{field_name} must be 1-256 characters"
        )
    if any(ord(ch) < 32 or ord(ch) == 127 for ch in value):
        raise VendorConfigurationError(f"{field_name} contains control characters")
    return value


def _validate_password(value: Any) -> str:
    if not isinstance(value, str) or not value:
        raise VendorConfigurationError("password must be a non-empty string")
    if len(value) > 512 or "\x00" in value:
        raise VendorConfigurationError("password is invalid or too long")
    return value


def _validate_code(value: Any) -> str:
    if not isinstance(value, str):
        raise VendorConfigurationError("verification code must be a string")
    value = value.strip()
    if not value or len(value) > 64:
        raise VendorConfigurationError(
            "verification code must be 1-64 characters"
        )
    if any(ord(ch) < 32 or ord(ch) == 127 for ch in value):
        raise VendorConfigurationError(
            "verification code contains control characters"
        )
    return value


def _normalize_area(value: Any) -> str:
    # AccountApi.login_by_password reads Country.region (data_model/country.py,
    # fields: id, chinese_name, english_name, region) and sends it as Area.
    # The live server also proves Area is a Go string:
    # "cannot unmarshal number into Go struct field LoginPwd.area of type string".
    if isinstance(value, bool):
        raise VendorConfigurationError(
            "area must be the country region string '1', '2' or '3'"
        )
    if isinstance(value, int):
        value = str(value)
    if not isinstance(value, str):
        raise VendorConfigurationError(
            "area must be the country region string '1', '2' or '3'"
        )
    value = value.strip()
    if value not in {"1", "2", "3"}:
        raise VendorConfigurationError(
            "area must be the Country.region string '1' (America), '2' "
            "(Europe) or '3' (China) from country_region_data.json"
        )
    return value


def _normalize_component_kind(value: Any) -> str:
    if not isinstance(value, str):
        raise VendorConfigurationError("firmware component must be a string")
    normalized = value.strip().casefold()
    if normalized not in FIRMWARE_COMPONENT_KINDS:
        raise VendorConfigurationError(
            "firmware component must be one of "
            + ", ".join(FIRMWARE_COMPONENT_KINDS)
        )
    return normalized


def _normalize_versions(values: Mapping[str, Any] | None) -> dict[str, str]:
    if values is None:
        return {}
    if not isinstance(values, Mapping):
        raise VendorConfigurationError("current_versions must be a mapping")
    normalized: dict[str, str] = {}
    for key, value in values.items():
        if not isinstance(key, str):
            raise VendorConfigurationError("current_versions keys must be strings")
        canonical = _VERSION_ALIASES.get(key.strip().casefold())
        if canonical is None:
            raise VendorConfigurationError(
                f"unknown current_versions key {key!r}; use ctr, dr, ble, bt or rf"
            )
        normalized[canonical] = _validate_version(value, f"current_versions[{key}]")
    return normalized


def _version_tuple(value: str) -> tuple[int, ...] | None:
    match = _VERSION_RE.search(value)
    if match is None:
        return None
    return tuple(int(part) for part in match.group(1).split("."))


def compare_versions(current: str, remote: str) -> str:
    """Compare two firmware version strings.

    Returns "newer" when remote is newer than current, "same", "older", or
    "unknown" when either value has no numeric version. The app's exact
    compare_version body was not recoverable; this uses the numeric prefix (so
    rk1.68 compares as 1.68). Treat the result as advisory and use the vendor's
    package URL as the availability signal.
    """

    left = _version_tuple(_text(current))
    right = _version_tuple(_text(remote))
    if left is None or right is None:
        return "unknown"
    width = max(len(left), len(right))
    padded_left = left + (0,) * (width - len(left))
    padded_right = right + (0,) * (width - len(right))
    if padded_right > padded_left:
        return "newer"
    if padded_right < padded_left:
        return "older"
    return "same"


def normalize_region(region: int | str | Region | None) -> Region | None:
    """Normalize a region id/name. None/global means global-only.

    Regional account/import/sync services live only on us/eu/cn. Global
    (gs.sidus.link) is used by the firmware and product endpoints.
    """

    if region is None:
        return None
    if isinstance(region, Region):
        return region
    if isinstance(region, bool):
        raise VendorConfigurationError("region must be 1, 2, 3 or a name")
    if isinstance(region, int):
        try:
            return Region(region)
        except ValueError:
            raise VendorConfigurationError(
                "region must be 1 (us), 2 (eu) or 3 (cn)"
            ) from None
    if isinstance(region, str):
        key = region.strip().casefold()
        aliases = {
            "1": Region.AMERICA,
            "us": Region.AMERICA,
            "america": Region.AMERICA,
            "na": Region.AMERICA,
            "2": Region.EUROPE,
            "eu": Region.EUROPE,
            "europe": Region.EUROPE,
            "3": Region.CHINA,
            "cn": Region.CHINA,
            "china": Region.CHINA,
            "global": None,
            "gs": None,
        }
        if key in aliases:
            return aliases[key]
    raise VendorConfigurationError(
        "region must be 1/us, 2/eu, 3/cn, or global/gs"
    )


def regional_base_url(region: int | str | Region) -> str:
    """Return the regional account/import/sync base URL.

    Raises VendorConfigurationError for the global region because the live
    gs.sidus.link host returns nginx 404 for /uc and /amaran.
    """

    normalized = normalize_region(region)
    if normalized is None:
        raise VendorConfigurationError(
            "regional operations require region 1/us, 2/eu or 3/cn; "
            "gs.sidus.link does not serve /uc or /amaran"
        )
    return REGION_BASE_URLS[int(normalized)]


def _validate_api_url(url: str) -> str:
    parsed = urllib.parse.urlsplit(url)
    if parsed.scheme != "https":
        raise VendorURLRejected(f"vendor API URL must use HTTPS: {url}")
    if parsed.username or parsed.password:
        raise VendorURLRejected("vendor API URL must not contain credentials")
    host = (parsed.hostname or "").casefold().rstrip(".")
    if host not in _ALLOWED_API_HOSTS:
        raise VendorURLRejected(
            f"vendor API host {host!r} is not allowlisted; "
            f"allowed: {', '.join(sorted(_ALLOWED_API_HOSTS))}"
        )
    if parsed.port not in (None, 443):
        raise VendorURLRejected("vendor API URL must use the default HTTPS port")
    if parsed.fragment:
        raise VendorURLRejected("vendor API URL must not contain a fragment")
    return url


def _validate_download_url(url: str) -> str:
    parsed = urllib.parse.urlsplit(url)
    if parsed.scheme != "https":
        raise VendorURLRejected(
            "refusing non-HTTPS download URL; only allowlisted vendor origins "
            "over HTTPS are accepted"
        )
    if parsed.username or parsed.password:
        raise VendorURLRejected("download URL must not contain credentials")
    host = (parsed.hostname or "").casefold().rstrip(".")
    if host not in _ALLOWED_DOWNLOAD_HOSTS:
        raise VendorURLRejected(
            f"download host {host!r} is not allowlisted; allowed: "
            f"{', '.join(sorted(_ALLOWED_DOWNLOAD_HOSTS))}"
        )
    if parsed.port not in (None, 443):
        raise VendorURLRejected("download URL must use the default HTTPS port")
    if parsed.fragment:
        raise VendorURLRejected("download URL must not contain a fragment")
    return urllib.parse.urlunsplit(
        ("https", host, parsed.path or "/", parsed.query, "")
    )


def resolve_firmware_url(value: str) -> str:
    """Resolve a firmware URL from the vendor response to an allowlisted URL.

    FirmwareInfoResult may contain either *_firmware_url (relative, e.g.
    media/public/...) or *_firmware_url_entire (absolute). The app resolves
    relative paths against FIRMWARE_CDN_BASE.
    """

    if not isinstance(value, str):
        raise VendorURLRejected("firmware URL must be a string")
    text = value.strip()
    if not text:
        raise VendorURLRejected("firmware URL is empty")
    if "\x00" in text or any(ord(ch) < 32 for ch in text):
        raise VendorURLRejected("firmware URL contains control characters")
    if "\\" in text:
        raise VendorURLRejected("firmware URL must use forward slashes")
    if text.startswith("//"):
        raise VendorURLRejected("scheme-relative firmware URLs are not accepted")
    parsed = urllib.parse.urlsplit(text)
    if parsed.scheme or parsed.netloc:
        return _validate_download_url(text)
    if any(part == ".." for part in PurePosixPath(text).parts):
        raise VendorURLRejected("firmware URL must not contain '..'")
    return _validate_download_url(urllib.parse.urljoin(FIRMWARE_CDN_BASE, text))


def _safe_filename(value: str, fallback: str) -> str:
    cleaned = _SAFE_NAME_RE.sub("_", value).strip("._-")
    return cleaned[:96] or fallback


def _unique_path(path: Path, overwrite: bool) -> Path:
    if overwrite or not path.exists():
        return path
    for index in range(1, 1000):
        candidate = path.with_name(f"{path.stem}-{index}{path.suffix}")
        if not candidate.exists():
            return candidate
    raise VendorDownloadError(f"could not choose a unique filename for {path}")


def _unique_dir(path: Path) -> Path:
    if not path.exists():
        return path
    for index in range(1, 1000):
        candidate = path.with_name(f"{path.name}-{index}")
        if not candidate.exists():
            return candidate
    raise VendorDownloadError(f"could not choose a unique directory for {path}")


def _read_limited(response: Any, limit: int, deadline: float, url: str) -> bytes:
    chunks: list[bytes] = []
    total = 0
    while True:
        if time.monotonic() > deadline:
            raise VendorNetworkError(f"timed out reading vendor response from {url}")
        chunk = response.read(min(65536, limit - total + 1))
        if not chunk:
            break
        total += len(chunk)
        if total > limit:
            raise VendorSchemaError(
                f"vendor response exceeded {limit} bytes; refusing to buffer it"
            )
        chunks.append(chunk)
    return b"".join(chunks)


# ---------------------------------------------------------------------------
# Redirect policy and HTTP plumbing
# ---------------------------------------------------------------------------


class _SafeRedirectHandler(urllib.request.HTTPRedirectHandler):
    """Follow redirects only when every hop stays on an allowlisted vendor host."""

    max_redirections = 5

    def redirect_request(self, req, fp, code, msg, headers, newurl):  # type: ignore[override]
        absolute = urllib.parse.urljoin(req.full_url, newurl)
        _validate_download_url(absolute)
        return super().redirect_request(req, fp, code, msg, headers, absolute)


def _build_opener() -> urllib.request.OpenerDirector:
    return urllib.request.build_opener(_SafeRedirectHandler)


def _encode_json_body(body: Mapping[str, Any]) -> bytes:
    try:
        return json.dumps(
            body,
            ensure_ascii=False,
            allow_nan=False,
            separators=(",", ":"),
        ).encode("utf-8")
    except (TypeError, ValueError) as exc:
        raise VendorConfigurationError(f"request body is not JSON-safe: {exc}") from None


# ---------------------------------------------------------------------------
# Client
# ---------------------------------------------------------------------------


class VendorClient:
    """Async vendor HTTP client with no ambient credentials or session state.

    The client stores only non-secret configuration (region, timeouts, optional
    observed request metadata). Tokens are passed to each authenticated method
    and are never retained or logged.
    """

    def __init__(
        self,
        *,
        region: int | str | Region | None = None,
        timeout: float = 20.0,
        download_timeout: float = 120.0,
        max_response_bytes: int = 4 * 1024 * 1024,
        max_download_bytes: int = 128 * 1024 * 1024,
        max_extracted_bytes: int = 256 * 1024 * 1024,
        max_archive_files: int = 256,
        language: str = "en",
        user_agent: str = "amaran-rune/0.2.0",
        request_metadata: Mapping[str, str] | None = None,
    ):
        self._region = normalize_region(region)
        self._regional_base = (
            REGION_BASE_URLS[int(self._region)] if self._region is not None else None
        )
        self._timeout = _positive_float(timeout, "timeout")
        self._download_timeout = _positive_float(download_timeout, "download_timeout")
        self._max_response_bytes = _positive_int(
            max_response_bytes, "max_response_bytes"
        )
        self._max_download_bytes = _positive_int(
            max_download_bytes, "max_download_bytes"
        )
        self._max_extracted_bytes = _positive_int(
            max_extracted_bytes, "max_extracted_bytes"
        )
        self._max_archive_files = _positive_int(
            max_archive_files, "max_archive_files"
        )
        self._language = _validate_language(language)
        self._user_agent = _validate_header_value(user_agent, "user_agent")
        self._request_metadata = _validate_request_metadata(request_metadata)
        self._opener = _build_opener()

    @property
    def region(self) -> Region | None:
        return self._region

    @property
    def regional_base(self) -> str | None:
        return self._regional_base

    # -- request helpers -------------------------------------------------

    def _require_regional_base(self) -> str:
        if self._regional_base is None:
            raise VendorConfigurationError(
                "this operation needs a regional account (region=1/us, 2/eu "
                "or 3/cn); gs.sidus.link does not serve /uc or /amaran"
            )
        return self._regional_base

    def _regional_url(self, path: str) -> str:
        base = self._require_regional_base()
        url = urllib.parse.urljoin(base, path.lstrip("/"))
        return _validate_api_url(url)

    def _headers(
        self,
        *,
        token: str | None = None,
        json_body: bool = False,
    ) -> dict[str, str]:
        headers = {
            "accept": "application/json",
            "user-agent": self._user_agent,
        }
        headers.update(self._request_metadata)
        if json_body:
            headers["content-type"] = "application/json"
        if token is not None:
            headers["token"] = _validate_token(token)
        return headers

    def _request_json_sync(
        self,
        method: str,
        url: str,
        *,
        token: str | None = None,
        params: Mapping[str, Any] | None = None,
        body: Mapping[str, Any] | None = None,
    ) -> Any:
        _validate_api_url(url)
        if params:
            query = urllib.parse.urlencode(
                {key: value for key, value in params.items() if value is not None}
            )
            if query:
                separator = "&" if urllib.parse.urlsplit(url).query else "?"
                url = url + separator + query
        data = _encode_json_body(body) if body is not None else None
        headers = self._headers(token=token, json_body=body is not None)
        request = urllib.request.Request(
            url,
            data=data,
            headers=headers,
            method=method,
        )
        deadline = time.monotonic() + self._timeout
        try:
            with self._opener.open(request, timeout=self._timeout) as response:
                status = response.getcode()
                if status != 200:
                    raise VendorHTTPError(
                        url, status, _read_limited(response, 8192, deadline, url)
                    )
                content_type = response.headers.get_content_type()
                charset = response.headers.get_content_charset() or "utf-8"
                payload = _read_limited(
                    response, self._max_response_bytes, deadline, url
                )
        except urllib.error.HTTPError as exc:
            try:
                error_body = exc.read(8192)
            except Exception:
                error_body = b""
            raise VendorHTTPError(url, exc.code, error_body) from None
        except urllib.error.URLError as exc:
            raise VendorNetworkError(f"vendor request to {url} failed: {exc.reason}") from None
        except TimeoutError:
            raise VendorNetworkError(f"vendor request to {url} timed out") from None
        except OSError as exc:
            raise VendorNetworkError(f"vendor request to {url} failed: {exc}") from None

        if not payload:
            raise VendorSchemaError(
                f"vendor returned an empty body for {url} (content-type {content_type})"
            )
        try:
            document = json.loads(payload.decode(charset))
        except (UnicodeDecodeError, json.JSONDecodeError):
            text = payload.decode("utf-8", "replace")
            raise VendorSchemaError(
                f"vendor returned non-JSON for {url}: {_snippet(text)}"
            ) from None
        if not isinstance(document, dict):
            raise VendorSchemaError(
                f"vendor response for {url} is not a JSON object"
            )
        code = document.get("code", document.get("status"))
        if code is None:
            raise VendorSchemaError(
                f"vendor response for {url} has no code/status field"
            )
        try:
            numeric_code = int(code)
        except (TypeError, ValueError):
            raise VendorSchemaError(
                f"vendor response for {url} has non-numeric code {code!r}"
            ) from None
        message = _text(document.get("msg") or document.get("message"))
        data_payload = document.get("data")
        if numeric_code not in VENDOR_SUCCESS_CODES:
            raise VendorResponseError(url, numeric_code, message, data_payload)
        return data_payload

    async def _request_json(
        self,
        method: str,
        url: str,
        *,
        token: str | None = None,
        params: Mapping[str, Any] | None = None,
        body: Mapping[str, Any] | None = None,
    ) -> Any:
        return await asyncio.to_thread(
            self._request_json_sync,
            method,
            url,
            token=token,
            params=params,
            body=body,
        )

    # -- firmware --------------------------------------------------------

    async def get_firmware_info(
        self,
        uuid_ascii_code: str,
        *,
        ctr_hardware_version: str,
        dr_hardware_version: str,
        ble_hardware_version: str,
        language: str | None = None,
    ) -> FirmwareInfo:
        """Look up the vendor firmware record for one fixture product.

        uuid_ascii_code comes from the fixture/product metadata (the installed
        app's fixture_config.json stores it as uuid, e.g. 00005). The three
        version arguments are the fixture's reported hardware revisions (the
        app's node record calls them control_hardware_version,
        driver_hardware_version and ble_hardware_version). They are required
        because the endpoint returns no package data for a placeholder 0.0;
        this client will not turn a missing hardware revision into a silent
        no-update result.
        """

        uuid = _validate_uuid(uuid_ascii_code)
        params = {
            "uuid_ascii_code": uuid,
            "ctr_hardware_version": _validate_hardware_version(
                ctr_hardware_version, "ctr_hardware_version"
            ),
            "dr_hardware_version": _validate_hardware_version(
                dr_hardware_version, "dr_hardware_version"
            ),
            "ble_hardware_version": _validate_hardware_version(
                ble_hardware_version, "ble_hardware_version"
            ),
            "language_mark": _validate_language(
                self._language if language is None else language
            ),
        }
        data = await self._request_json("GET", FIRMWARE_INFO_URL, params=params)
        return _firmware_info_from_payload(data, requested_uuid=uuid)

    async def check_firmware(
        self,
        uuid_ascii_code: str,
        *,
        ctr_hardware_version: str,
        dr_hardware_version: str,
        ble_hardware_version: str,
        current_versions: Mapping[str, str] | None = None,
        language: str | None = None,
    ) -> FirmwareCheckResult:
        """Look up firmware and compare it with the supplied current versions.

        The three hardware-version arguments are hardware revisions sent to
        the vendor, not the current firmware versions. current_versions holds
        the fixture's current software/firmware versions (canonical keys ctr,
        dr, ble, bt, rf, plus aliases such as ble_software_version). If a
        current version is omitted, its version relation is "unknown" but the
        vendor package availability is still reported.
        """

        info = await self.get_firmware_info(
            uuid_ascii_code,
            ctr_hardware_version=ctr_hardware_version,
            dr_hardware_version=dr_hardware_version,
            ble_hardware_version=ble_hardware_version,
            language=language,
        )
        return evaluate_firmware(info, current_versions)

    async def download_firmware(
        self,
        firmware: FirmwareInfo,
        kind: str,
        destination: str | os.PathLike[str],
        *,
        extract: bool = True,
        overwrite: bool = False,
        verify_size: bool = True,
    ) -> FirmwareArtifact:
        """Download one component package into a directory and extract ZIPs.

        destination is a directory (created with mode 0700 if missing). Only
        URLs returned by the vendor and accepted by the allowlist are fetched.
        The file is written atomically with mode 0600. Raw Intel HEX and binary
        packages are kept as-is; ZIP packages are extracted with
        traversal/symlink/encryption/size checks.
        """

        if not isinstance(firmware, FirmwareInfo):
            raise VendorConfigurationError("firmware must be a FirmwareInfo")
        normalized_kind = _normalize_component_kind(kind)
        component = firmware.component(normalized_kind)
        if component.download_url is None:
            detail = component.url_error or "vendor returned no firmware URL"
            raise VendorNoFirmware(
                f"no downloadable {normalized_kind.upper()} firmware for "
                f"{firmware.uuid_ascii_code}: {detail}"
            )
        expected_size = component.size if verify_size and component.size > 0 else 0
        return await asyncio.to_thread(
            self._download_sync,
            component.download_url,
            Path(destination),
            extract=extract,
            overwrite=overwrite,
            expected_size=expected_size,
            kind=normalized_kind,
            version=component.version,
            uuid_ascii_code=firmware.uuid_ascii_code,
        )

    # -- imports ---------------------------------------------------------

    async def get_importable(self, *, token: str) -> dict[str, Any]:
        """Return data from GET /amaran/mesh/importable.

        The server-defined importable value is returned unmodified; this
        method does not guess its type.
        """

        data = await self._request_json(
            "GET", self._regional_url(_IMPORTABLE_PATH), token=token
        )
        if not isinstance(data, dict):
            raise VendorSchemaError(
                "importable response data is not an object"
            )
        if "importable" not in data:
            raise VendorSchemaError(
                "importable response data has no 'importable' field"
            )
        return data

    async def get_import_mesh_files(self, *, token: str) -> tuple[MeshImportFile, ...]:
        """Return the account's importable mesh files (importFileList)."""

        data = await self._request_json(
            "GET", self._regional_url(_IMPORT_FILE_LIST_PATH), token=token
        )
        if not isinstance(data, list):
            raise VendorSchemaError(
                "importFileList response data is not a list"
            )
        files: list[MeshImportFile] = []
        for index, item in enumerate(data):
            if not isinstance(item, dict):
                raise VendorSchemaError(
                    f"importFileList item {index} is not an object"
                )
            if item.get("mesh_file_id") is None:
                raise VendorSchemaError(
                    f"importFileList item {index} has no mesh_file_id"
                )
            files.append(
                MeshImportFile(
                    mesh_file_id=item.get("mesh_file_id"),
                    mesh_file_name=_text(item.get("mesh_file_name")),
                    mesh_file_path=_text(item.get("mesh_file_path")),
                    mesh_file_size=_as_int(
                        item.get("mesh_file_size") or 0, "mesh_file_size"
                    ),
                    fk_user_id=item.get("fk_user_id"),
                    is_delete=item.get("is_delete"),
                    mesh_scenes=item.get("mesh_scenes"),
                    raw=item,
                )
            )
        return tuple(files)

    async def confirm_import(self, mesh_file_id: Any, *, token: str) -> Any:
        """POST the import confirmation for one mesh_file_id.

        HTTP success means the server accepted the confirmation. It does not
        assert that the scene was imported locally or that any fixture changed.
        """

        if isinstance(mesh_file_id, bool) or mesh_file_id is None:
            raise VendorConfigurationError("mesh_file_id is required")
        if isinstance(mesh_file_id, int):
            if mesh_file_id < 0:
                raise VendorConfigurationError("mesh_file_id must be >= 0")
            body_id: Any = mesh_file_id
        elif isinstance(mesh_file_id, str):
            body_id = _validate_account_value(mesh_file_id, "mesh_file_id")
        else:
            raise VendorConfigurationError(
                "mesh_file_id must be an integer or string"
            )
        return await self._request_json(
            "POST",
            self._regional_url(_IMPORT_CONFIRM_PATH),
            token=token,
            body={"mesh_file_id": body_id},
        )

    # -- read-only sync --------------------------------------------------

    async def mesh_incremental(self, since: int = 0, *, token: str) -> dict[str, Any]:
        """Read mesh changes since update_time (/amaran/mesh/query)."""

        update_time = _bounded_int(since, "since")
        data = await self._request_json(
            "GET",
            self._regional_url(_MESH_QUERY_PATH),
            token=token,
            params={"update_time": update_time},
        )
        if not isinstance(data, dict):
            raise VendorSchemaError("mesh query response data is not an object")
        return data

    async def aggregate_snapshot(
        self,
        *,
        token: str,
        mesh_update_time: int = 0,
        fixture_update_time: int = 0,
        scene_update_time: int = 0,
        group_update_time: int = 0,
        quickshot_update_time: int = 0,
        preset_update_time: int = 0,
        scene_detail_update_time: int = 0,
        group_detail_update_time: int = 0,
        quickshot_detail_update_time: int = 0,
    ) -> dict[str, Any]:
        """Read the aggregate sync snapshot (/amaran/pack/query)."""

        values = {
            "mesh_update_time": mesh_update_time,
            "fixture_update_time": fixture_update_time,
            "scene_update_time": scene_update_time,
            "group_update_time": group_update_time,
            "quickshot_update_time": quickshot_update_time,
            "preset_update_time": preset_update_time,
            "scene_detail_update_time": scene_detail_update_time,
            "group_detail_update_time": group_detail_update_time,
            "quickshot_detail_update_time": quickshot_detail_update_time,
        }
        params = {
            key: _bounded_int(value, key) for key, value in values.items()
        }
        data = await self._request_json(
            "GET",
            self._regional_url(_AGGREGATE_QUERY_PATH),
            token=token,
            params=params,
        )
        if not isinstance(data, dict):
            raise VendorSchemaError("aggregate query response data is not an object")
        return data

    async def pack_sync_push(
        self,
        parameters: Mapping[str, Any],
        *,
        token: str,
    ) -> dict[str, Any]:
        """POST the app-shaped sync parameters to /amaran/pack/sync.

        AggregateApi.push_force sends the caller's parameters mapping directly
        as the JSON body with the token header; it is not wrapped in a
        data/parameters object. This client does not synthesize the per-collection
        item dicts: pass the mapping produced by the app's SyncService/sync
        strategies. The response data is PushForceResult.
        """

        if not isinstance(parameters, Mapping):
            raise VendorConfigurationError("parameters must be a mapping")
        for key in parameters:
            if not isinstance(key, str) or not key:
                raise VendorConfigurationError(
                    "parameters keys must be non-empty strings"
                )
        data = await self._request_json(
            "POST",
            self._regional_url(_PACK_SYNC_PATH),
            token=token,
            body=parameters,
        )
        if not isinstance(data, dict):
            raise VendorSchemaError("pack/sync response data is not an object")
        return data

    # -- account / session ----------------------------------------------

    async def get_verification_code(
        self,
        account: str,
        *,
        is_phone: bool,
        purpose: str = "login",
    ) -> Any:
        """Request a verification code.

        purpose is login, register or reset and maps to the three observed
        /uc/user/*Code routes. Only the Email or PhoneNumber field is sent,
        matching the server's validation errors.
        """

        if not isinstance(is_phone, bool):
            raise VendorConfigurationError("is_phone must be a bool")
        purpose_key = {
            "login": "verification_login",
            "register": "verification_register",
            "reset": "verification_reset",
        }.get(_text(purpose).casefold())
        if purpose_key is None:
            raise VendorConfigurationError(
                "purpose must be login, register or reset"
            )
        body = self._account_body(
            account, is_phone=is_phone, extra=None
        )
        return await self._request_json(
            "POST", self._regional_url(_ACCOUNT_PATHS[purpose_key]), body=body
        )

    async def login_with_password(
        self,
        account: str,
        password: str,
        *,
        area: str | int,
        is_phone: bool,
    ) -> dict[str, Any]:
        """Log in with email/phone and password.

        Area is the app's Country.region string: "1" (America), "2" (Europe)
        or "3" (China), exactly as stored in country_region_data.json and read
        by AccountApi.login_by_password. The live server also rejects a JSON
        number for this field ("Area ... of type string").

        The returned data contains the session token and expiry. This client
        does not store either; the caller owns secure persistence and must
        never log the returned token.
        """

        if not isinstance(is_phone, bool):
            raise VendorConfigurationError("is_phone must be a bool")
        body = self._account_body(
            account,
            is_phone=is_phone,
            extra={
                "Password": _validate_password(password),
                "Area": _normalize_area(area),
            },
        )
        data = await self._request_json(
            "POST", self._regional_url(_ACCOUNT_PATHS["login"]), body=body
        )
        if not isinstance(data, dict):
            raise VendorSchemaError("login response data is not an object")
        return data

    async def login_with_code(
        self,
        account: str,
        verification_code: str,
        *,
        area: str | int,
        is_phone: bool,
    ) -> dict[str, Any]:
        """Log in with email/phone and a verification code.

        Area is the Country.region string "1", "2" or "3", as on
        login_with_password.
        """

        if not isinstance(is_phone, bool):
            raise VendorConfigurationError("is_phone must be a bool")
        body = self._account_body(
            account,
            is_phone=is_phone,
            extra={
                "VerificationCode": _validate_code(verification_code),
                "Area": _normalize_area(area),
            },
        )
        data = await self._request_json(
            "POST", self._regional_url(_ACCOUNT_PATHS["login_by_code"]), body=body
        )
        if not isinstance(data, dict):
            raise VendorSchemaError("loginByCode response data is not an object")
        return data

    async def get_user_info(self, *, token: str) -> dict[str, Any]:
        """Read the authenticated user profile (getUserInfo)."""

        data = await self._request_json(
            "GET", self._regional_url(_ACCOUNT_PATHS["user_info"]), token=token
        )
        if not isinstance(data, dict):
            raise VendorSchemaError("getUserInfo response data is not an object")
        return data

    async def refresh_session(self, *, token: str) -> dict[str, Any]:
        """Refresh the session with the token header and no request body.

        The concrete AccountApi.refresh_token function builds exactly one
        one-key dict from the token and passes it as headers, the same pattern
        as get_user_info; no data/body argument is supplied. The response data
        is RefreshTokenBody (token, expire_time). The caller owns the returned
        token and must not log it.
        """

        data = await self._request_json(
            "POST", self._regional_url(_ACCOUNT_PATHS["refresh"]), token=token
        )
        if not isinstance(data, dict):
            raise VendorSchemaError("refreshToken response data is not an object")
        return data

    def _account_body(
        self,
        account: str,
        *,
        is_phone: bool,
        extra: Mapping[str, Any] | None,
    ) -> dict[str, Any]:
        identifier = _validate_account_value(account, "account")
        body: dict[str, Any] = {
            "PhoneNumber" if is_phone else "Email": identifier
        }
        if extra:
            body.update(extra)
        return body

    # -- download implementation ----------------------------------------

    def _download_sync(
        self,
        url: str,
        destination: Path,
        *,
        extract: bool,
        overwrite: bool,
        expected_size: int,
        kind: str,
        version: str,
        uuid_ascii_code: str,
    ) -> FirmwareArtifact:
        url = _validate_download_url(url)
        try:
            destination.mkdir(parents=True, exist_ok=True, mode=0o700)
        except OSError as exc:
            raise VendorDownloadError(
                f"could not create download directory {destination}: {exc}"
            ) from exc
        if not destination.is_dir():
            raise VendorDownloadError(f"destination is not a directory: {destination}")

        prefix = _safe_filename(
            "_".join(
                part
                for part in (uuid_ascii_code, kind, version)
                if part
            ),
            "firmware",
        )
        temp_path: Path | None = None
        extraction_dir: Path | None = None
        try:
            request = urllib.request.Request(
                url,
                headers={
                    "accept": "application/octet-stream",
                    "user-agent": self._user_agent,
                },
                method="GET",
            )
            deadline = time.monotonic() + self._download_timeout
            digest = hashlib.sha256()
            total = 0
            content_type = ""
            with self._opener.open(request, timeout=self._download_timeout) as response:
                status = response.getcode()
                if status != 200:
                    raise VendorHTTPError(
                        url,
                        status,
                        _read_limited(response, 8192, deadline, url),
                    )
                content_type = response.headers.get_content_type()
                content_length = response.headers.get("Content-Length")
                if content_length:
                    try:
                        declared = int(content_length)
                    except ValueError:
                        declared = 0
                    if declared > self._max_download_bytes:
                        raise VendorDownloadError(
                            f"vendor declared {declared} bytes, above the "
                            f"{self._max_download_bytes} byte limit"
                        )
                fd, raw_temp = tempfile.mkstemp(
                    prefix=".amaran-download-", dir=destination
                )
                temp_path = Path(raw_temp)
                os.chmod(temp_path, 0o600)
                with os.fdopen(fd, "wb") as output:
                    while True:
                        if time.monotonic() > deadline:
                            raise VendorDownloadError(
                                f"download from {url} exceeded "
                                f"{self._download_timeout} seconds"
                            )
                        chunk = response.read(65536)
                        if not chunk:
                            break
                        total += len(chunk)
                        if total > self._max_download_bytes:
                            raise VendorDownloadError(
                                f"download from {url} exceeded the "
                                f"{self._max_download_bytes} byte limit"
                            )
                        digest.update(chunk)
                        output.write(chunk)
                    output.flush()
                    os.fsync(output.fileno())

            if total == 0:
                raise VendorDownloadError(f"vendor returned an empty file for {url}")
            if expected_size and total != expected_size:
                raise VendorDownloadError(
                    f"downloaded {total} bytes for {url}, but the vendor "
                    f"reported {expected_size} bytes"
                )

            with temp_path.open("rb") as temporary:
                head = temporary.read(4096)
            if head.lstrip()[:1] == b"<" and b"<html" in head.lower():
                raise VendorDownloadError(
                    f"vendor returned an HTML page instead of a firmware file: {url}"
                )

            extension = _detect_extension(head)
            final_path = _unique_path(
                destination / f"{prefix}{extension}", overwrite
            )
            os.replace(temp_path, final_path)
            temp_path = None
            os.chmod(final_path, 0o600)

            if extension != ".zip":
                return FirmwareArtifact(
                    primary=final_path,
                    files=(final_path,),
                    archive=None,
                    sha256=digest.hexdigest(),
                    size=total,
                    content_type=content_type,
                    source_url=url,
                    kind=kind,
                    version=version,
                    uuid_ascii_code=uuid_ascii_code,
                )

            if not extract:
                return FirmwareArtifact(
                    primary=final_path,
                    files=(final_path,),
                    archive=final_path,
                    sha256=digest.hexdigest(),
                    size=total,
                    content_type=content_type,
                    source_url=url,
                    kind=kind,
                    version=version,
                    uuid_ascii_code=uuid_ascii_code,
                )

            extraction_dir = _unique_dir(destination / f"{prefix}_extracted")
            extracted = _extract_zip(
                final_path,
                extraction_dir,
                max_files=self._max_archive_files,
                max_bytes=self._max_extracted_bytes,
            )
            primary = _choose_primary(extracted)
            return FirmwareArtifact(
                primary=primary,
                files=tuple(extracted),
                archive=final_path,
                sha256=digest.hexdigest(),
                size=total,
                content_type=content_type,
                source_url=url,
                kind=kind,
                version=version,
                uuid_ascii_code=uuid_ascii_code,
            )
        except VendorError:
            if temp_path is not None:
                try:
                    temp_path.unlink()
                except OSError:
                    pass
            if extraction_dir is not None:
                _remove_tree(extraction_dir)
            raise
        except Exception as exc:
            if temp_path is not None:
                try:
                    temp_path.unlink()
                except OSError:
                    pass
            if extraction_dir is not None:
                _remove_tree(extraction_dir)
            raise VendorDownloadError(f"firmware download failed: {exc}") from exc


# ---------------------------------------------------------------------------
# Firmware parsing / comparison
# ---------------------------------------------------------------------------


def evaluate_firmware(
    info: FirmwareInfo,
    current_versions: Mapping[str, str] | None = None,
) -> FirmwareCheckResult:
    """Compare each vendor component with the supplied current versions.

    current_versions accepts canonical keys ctr, dr, ble, bt, rf and aliases
    such as control_hardware_version. The vendor package URL is the
    availability signal; version relation is separate because same-version
    rebuilds were observed.
    """

    normalized = _normalize_versions(current_versions)
    checks: list[FirmwareComponentCheck] = []
    for kind in FIRMWARE_COMPONENT_KINDS:
        component = info.components[kind]
        current = normalized.get(kind, "")
        if not component.available:
            reason = component.url_error or "vendor returned no download URL"
            relation = "not_available"
        elif not component.version:
            reason = "vendor returned no version for an available package"
            relation = "unknown"
        elif component.size <= 0:
            reason = "vendor returned an available URL but no size"
            relation = compare_versions(current, component.version)
        else:
            reason = ""
            relation = compare_versions(current, component.version)
        package_available = component.available
        update_available = package_available and relation == "newer"
        if package_available and relation == "same" and not reason:
            reason = (
                "vendor offers a same-version package; version comparison does "
                "not prove an upgrade"
            )
        elif package_available and relation == "unknown" and not reason:
            reason = "current version is unknown; cannot prove an upgrade"
        elif package_available and relation == "older" and not reason:
            reason = "vendor package is older than the reported current version"
        checks.append(
            FirmwareComponentCheck(
                kind=kind,
                current_version=current,
                remote_version=component.version,
                version_relation=relation,
                package_available=package_available,
                update_available=update_available,
                reason=reason,
                component=component,
            )
        )
    return FirmwareCheckResult(info=info, checks=tuple(checks))


def _firmware_info_from_payload(
    payload: Any,
    *,
    requested_uuid: str,
) -> FirmwareInfo:
    if not isinstance(payload, dict):
        raise VendorSchemaError("firmware response data is not an object")
    uuid = _text(payload.get("uuid_ascii_code"))
    if not uuid:
        raise VendorSchemaError(
            "firmware response has no uuid_ascii_code; the server may have "
            "returned a record-not-found payload"
        )
    if uuid.casefold() != requested_uuid.casefold():
        raise VendorSchemaError(
            f"firmware response uuid {uuid!r} does not match the requested "
            f"{requested_uuid!r}; refusing to associate the package with another model"
        )
    components: dict[str, FirmwareComponent] = {}
    for kind in FIRMWARE_COMPONENT_KINDS:
        version = _text(payload.get(f"{kind}_firmware_version"))
        if kind == "ble" and not version:
            # The installed app's firmware_api model names this field
            # ble_hardware_version; the live endpoint returns
            # ble_firmware_version. Accept both observed spellings.
            version = _text(payload.get("ble_hardware_version"))
        size = _as_int(payload.get(f"{kind}_firmware_size") or 0, f"{kind}_firmware_size")
        relative_url = _text(payload.get(f"{kind}_firmware_url"))
        absolute_url = _text(payload.get(f"{kind}_firmware_url_entire"))
        download_url: str | None = None
        url_error: str | None = None
        candidates = [candidate for candidate in (absolute_url, relative_url) if candidate]
        for candidate in candidates:
            try:
                download_url = resolve_firmware_url(candidate)
                break
            except VendorURLRejected as exc:
                url_error = str(exc)
        components[kind] = FirmwareComponent(
            kind=kind,
            version=version,
            size=size,
            relative_url=relative_url,
            absolute_url=absolute_url or download_url or "",
            updated_time=_text(payload.get(f"{kind}_firmware_updated_time")),
            detail=_text(payload.get(f"{kind}_firmware_detail")),
            download_url=download_url,
            url_error=url_error,
        )
    return FirmwareInfo(
        uuid_ascii_code=uuid,
        product_name=_text(payload.get("product_name")),
        offered_by=_text(payload.get("offered_by")),
        product_released_date=_text(payload.get("product_released_date")),
        ota_downloads=_as_int(payload.get("ota_downloads") or 0, "ota_downloads"),
        components=components,
        raw=payload,
    )


# ---------------------------------------------------------------------------
# Safe archive extraction / download helpers
# ---------------------------------------------------------------------------


def _detect_extension(head: bytes) -> str:
    if head.startswith(b"PK\x03\x04") or head.startswith(b"PK\x05\x06"):
        return ".zip"
    sample = head[:4096]
    if sample.startswith(b":") or (b"\n:" in sample and b":" in sample):
        return ".hex"
    return ".bin"


def _choose_primary(files: list[Path]) -> Path:
    if not files:
        raise VendorDownloadError("archive contained no files")
    priority = {".hex": 0, ".bin": 1, ".img": 2, ".fw": 3, ".dfu": 4}
    return sorted(
        files,
        key=lambda path: (priority.get(path.suffix.casefold(), 99), str(path)),
    )[0]


def _safe_zip_target(root: Path, name: str) -> Path:
    if not name or "\x00" in name:
        raise VendorDownloadError("archive member has an empty or NUL name")
    if "\\" in name:
        raise VendorDownloadError(f"archive member uses a backslash: {name!r}")
    if name.startswith("/") or _WINDOWS_DRIVE_RE.match(name):
        raise VendorDownloadError(f"archive member uses an absolute path: {name!r}")
    parts = PurePosixPath(name).parts
    if any(part in ("", ".", "..") for part in parts):
        raise VendorDownloadError(f"archive member has an unsafe path: {name!r}")
    target = root.joinpath(*parts)
    root_resolved = root.resolve()
    target_resolved = target.resolve(strict=False)
    if not target_resolved.is_relative_to(root_resolved):
        raise VendorDownloadError(f"archive member escapes the destination: {name!r}")
    return target


def _extract_zip(
    archive: Path,
    target_dir: Path,
    *,
    max_files: int,
    max_bytes: int,
) -> list[Path]:
    """Extract regular files only, with traversal/symlink/size guards."""

    target_dir.mkdir(mode=0o700, parents=False, exist_ok=False)
    files: list[Path] = []
    seen: set[str] = set()
    total = 0
    try:
        with zipfile.ZipFile(archive) as bundle:
            infos = bundle.infolist()
            if len(infos) > max_files:
                raise VendorDownloadError(
                    f"archive contains {len(infos)} entries, above the "
                    f"{max_files} entry limit"
                )
            for info in infos:
                if info.flag_bits & 0x1:
                    raise VendorDownloadError(
                        f"archive member is encrypted: {info.filename!r}"
                    )
                mode = info.external_attr >> 16
                if stat.S_ISLNK(mode):
                    raise VendorDownloadError(
                        f"archive member is a symlink: {info.filename!r}"
                    )
                file_type = stat.S_IFMT(mode)
                if file_type and not (stat.S_ISREG(mode) or stat.S_ISDIR(mode)):
                    raise VendorDownloadError(
                        f"archive member is not a regular file: {info.filename!r}"
                    )
                target = _safe_zip_target(target_dir, info.filename)
                key = str(target).casefold()
                if key in seen:
                    raise VendorDownloadError(
                        f"archive contains duplicate member {info.filename!r}"
                    )
                seen.add(key)
                if info.is_dir():
                    target.mkdir(parents=True, exist_ok=True, mode=0o700)
                    continue
                if info.file_size < 0:
                    raise VendorDownloadError(
                        f"archive member has a negative size: {info.filename!r}"
                    )
                total += info.file_size
                if total > max_bytes:
                    raise VendorDownloadError(
                        f"archive expands beyond the {max_bytes} byte limit"
                    )
                target.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
                written = 0
                with bundle.open(info) as source:
                    with open(target, "xb") as output:
                        while True:
                            chunk = source.read(65536)
                            if not chunk:
                                break
                            written += len(chunk)
                            if written > info.file_size:
                                raise VendorDownloadError(
                                    f"archive member expanded beyond its "
                                    f"declared size: {info.filename!r}"
                                )
                            output.write(chunk)
                if written != info.file_size:
                    raise VendorDownloadError(
                        f"archive member was truncated: {info.filename!r}"
                    )
                os.chmod(target, 0o600)
                files.append(target)
    except VendorError:
        _remove_tree(target_dir)
        raise
    except (OSError, zipfile.BadZipFile, RuntimeError) as exc:
        _remove_tree(target_dir)
        raise VendorDownloadError(f"could not extract archive: {exc}") from exc
    if not files:
        _remove_tree(target_dir)
        raise VendorDownloadError("archive contained no regular files")
    return sorted(files)


def _remove_tree(path: Path) -> None:
    try:
        shutil.rmtree(path)
    except OSError:
        pass


def _positive_float(value: Any, name: str) -> float:
    if isinstance(value, bool):
        raise VendorConfigurationError(f"{name} must be a positive number")
    try:
        parsed = float(value)
    except (TypeError, ValueError):
        raise VendorConfigurationError(
            f"{name} must be a positive number"
        ) from None
    if not (parsed > 0) or parsed == float("inf") or parsed != parsed:
        raise VendorConfigurationError(f"{name} must be a finite positive number")
    return parsed


def _positive_int(value: Any, name: str) -> int:
    if isinstance(value, bool):
        raise VendorConfigurationError(f"{name} must be a positive integer")
    try:
        parsed = int(value)
    except (TypeError, ValueError):
        raise VendorConfigurationError(
            f"{name} must be a positive integer"
        ) from None
    if parsed <= 0:
        raise VendorConfigurationError(f"{name} must be a positive integer")
    return parsed


def _validate_header_value(value: Any, name: str) -> str:
    if not isinstance(value, str) or not value:
        raise VendorConfigurationError(f"{name} must be a non-empty string")
    if len(value) > 512:
        raise VendorConfigurationError(f"{name} is too long")
    if any(ord(ch) < 32 or ord(ch) == 127 for ch in value):
        raise VendorConfigurationError(f"{name} contains control characters")
    return value


def _validate_request_metadata(
    values: Mapping[str, str] | None,
) -> dict[str, str]:
    if values is None:
        return {}
    if not isinstance(values, Mapping):
        raise VendorConfigurationError("request_metadata must be a mapping")
    allowed = {
        "platform",
        "machine_id",
        "device_language",
        "language_code",
        "current_language",
        "product_version",
        "request_source",
    }
    result: dict[str, str] = {}
    for key, value in values.items():
        if key not in allowed:
            raise VendorConfigurationError(
                f"request_metadata key {key!r} is not an observed app header; "
                f"allowed: {', '.join(sorted(allowed))}"
            )
        result[key] = _validate_header_value(value, f"request_metadata[{key}]")
    return result
