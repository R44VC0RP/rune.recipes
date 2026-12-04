"""MCP stdio server for the standalone Glam control engine.

This module is a protocol adapter only.  Every engine operation is forwarded
over the shared local socket through amaran_cli.rpc.request; this file never
imports the transport, store, SDK or vendor database and never talks to
Bluetooth directly.

Transport: MCP revision 2025-11-25, the last stable revision that uses the
initialize/initialized handshake, carried as newline-delimited JSON-RPC 2.0 on
stdin/stdout.  Only the Python standard library is required.
"""

from __future__ import annotations

import json
import math
import re
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Any, BinaryIO

from .rpc import RemoteError, app_home, request, start_daemon

# The newest stable MCP revision with the initialize handshake.  The 2026-07-28
# revision replaced the handshake with stateless per-request metadata.
PROTOCOL_VERSION = "2025-11-25"
SERVER_NAME = "glam"
SERVER_TITLE = "Glam"
SERVER_VERSION = "0.2.0"

MAX_LINE_BYTES = 4 * 1024 * 1024
MAX_ARGUMENT_BYTES = 900 * 1024
MAX_MESSAGE_CHARS = 2000

COLLECTION_KINDS = ("groups", "scenes", "presets", "quick_actions", "workspaces")
CONTROL_MODES = (
    "power",
    "brightness",
    "cct",
    "hsi",
    "rgb",
    "effect",
    "fan",
    "boost",
    "identify",
)
FIRMWARE_COMPONENTS = ("ctr", "dr", "ble", "bt", "rf")
FIRMWARE_INSTALL_COMPONENTS = ("ble", "dr", "ctr")
# Mirrors the engine's accepted cloud aggregate filters.  The values are
# forwarded unchanged; this is schema metadata, not domain logic.
CLOUD_UPDATE_TIME_KEYS = (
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

INSTRUCTIONS = (
    "Controls Amaran BLE mesh lights through the local Glam engine. "
    "Initialization and metadata calls never connect to Bluetooth, and read-only "
    "tools never change lighting. SDK read tools may connect radio without writing "
    "a light. Device lifecycle tools create the local network and scan, pair, "
    "rename, remove or forget fixtures; pair, remove and forget require "
    "confirm=true with no default. firmware_check, firmware_download and "
    "firmware_prepare never flash; prepare also requires confirm=true. "
    "firmware_update requires confirm=true and queues a sequential background job. "
    "Poll jobs and use jobs_verify for the expected-version readback. A job with "
    "state queued or running is not complete; succeeded means the SDK reported "
    "completion, while failed and unconfirmed are not success. Legacy native BLE "
    "transport options remain available through glam_request. Account tools never "
    "return tokens or OpenAPI keys; password and verification code inputs are "
    "write-only. Cloud list and pull only read vendor data; cloud push and import "
    "confirmation are unsupported. glam_request is an explicit escape hatch for "
    "engine actions that have no typed tool; prefer the typed tools."
)


# ---------------------------------------------------------------------------
# JSON Schema helpers (the small subset used by the tool definitions)
# ---------------------------------------------------------------------------


def _string_schema(
    description: str,
    *,
    min_length: int = 1,
    max_length: int | None = None,
    default: str | None = None,
    enum: tuple[str, ...] | None = None,
    pattern: str | None = None,
    write_only: bool = False,
) -> dict[str, Any]:
    schema: dict[str, Any] = {"type": "string", "description": description}
    if min_length is not None:
        schema["minLength"] = min_length
    if max_length is not None:
        schema["maxLength"] = max_length
    if default is not None:
        schema["default"] = default
    if enum is not None:
        schema["enum"] = list(enum)
    if pattern is not None:
        schema["pattern"] = pattern
    if write_only:
        schema["writeOnly"] = True
    return schema


def _number_schema(
    description: str, *, minimum: float | None = None, maximum: float | None = None
) -> dict[str, Any]:
    schema: dict[str, Any] = {"type": "number", "description": description}
    if minimum is not None:
        schema["minimum"] = minimum
    if maximum is not None:
        schema["maximum"] = maximum
    return schema


def _integer_schema(
    description: str,
    *,
    minimum: int | None = None,
    maximum: int | None = None,
    enum: tuple[int, ...] | None = None,
) -> dict[str, Any]:
    schema: dict[str, Any] = {"type": "integer", "description": description}
    if minimum is not None:
        schema["minimum"] = minimum
    if maximum is not None:
        schema["maximum"] = maximum
    if enum is not None:
        schema["enum"] = list(enum)
    return schema


def _boolean_schema(description: str) -> dict[str, Any]:
    return {"type": "boolean", "description": description}


def _free_object_schema(description: str) -> dict[str, Any]:
    return {"type": "object", "description": description, "additionalProperties": True}


def _object_schema(
    properties: dict[str, Any] | None = None,
    required: tuple[str, ...] = (),
) -> dict[str, Any]:
    schema: dict[str, Any] = {
        "type": "object",
        "properties": properties or {},
        "additionalProperties": False,
    }
    if required:
        schema["required"] = list(required)
    return schema


def _annotations(
    *, read_only: bool, destructive: bool, idempotent: bool, open_world: bool
) -> dict[str, bool]:
    return {
        "readOnlyHint": read_only,
        "destructiveHint": destructive,
        "idempotentHint": idempotent,
        "openWorldHint": open_world,
    }


@dataclass(frozen=True)
class ToolSpec:
    name: str
    title: str
    description: str
    input_schema: dict[str, Any]
    annotations: dict[str, bool]
    handler: str


def _target_schema(description: str) -> dict[str, Any]:
    return _string_schema(description, max_length=512)


def _kind_schema(description: str) -> dict[str, Any]:
    return _string_schema(description, enum=COLLECTION_KINDS)


def _region_schema() -> dict[str, Any]:
    return _integer_schema(
        "Vendor region: 1 Americas, 2 Europe, 3 China.",
        enum=(1, 2, 3),
    )


def _confirm_schema() -> dict[str, Any]:
    return {
        "type": "boolean",
        "const": True,
        "description": "Must be literally true; there is no default.",
    }


def _fixture_ids_schema() -> dict[str, Any]:
    return {
        "type": "array",
        "description": "Optional fixture ids to target; replaces target when present.",
        "items": _string_schema("Fixture id.", max_length=128),
        "minItems": 1,
    }


def _components_schema(components: tuple[str, ...]) -> dict[str, Any]:
    return {
        "type": "array",
        "description": "Optional firmware components.",
        "items": _string_schema("Firmware component.", enum=components),
        "minItems": 1,
        "maxItems": len(components),
    }


def _component_schema(components: tuple[str, ...]) -> dict[str, Any]:
    return _string_schema("Firmware component.", enum=components)


def _language_schema() -> dict[str, Any]:
    return _string_schema("Optional vendor language code.", max_length=32)


def _version_schema() -> dict[str, Any]:
    return _string_schema("Optional expected target version.", max_length=64)


def _sha256_schema() -> dict[str, Any]:
    return _string_schema(
        "Optional expected package SHA-256.",
        max_length=64,
        pattern=r"^[0-9A-Fa-f]{64}$",
    )


TOOLS: tuple[ToolSpec, ...] = (
    ToolSpec(
        name="snapshot",
        title="Engine snapshot",
        description=(
            "Read the local engine snapshot: connection state, fixtures, saved "
            "collections, settings, capabilities, revision and jobs (including SDK "
            "progress for active jobs). Fixture state null means unknown, never "
            "online. Starts the local engine if needed and never connects to "
            "Bluetooth."
        ),
        input_schema=_object_schema(),
        annotations=_annotations(
            read_only=True, destructive=False, idempotent=True, open_world=False
        ),
        handler="_tool_snapshot",
    ),
    ToolSpec(
        name="lights",
        title="List fixtures",
        description=(
            "List configured fixtures with their id, key, name, mesh address, model, "
            "capabilities and last known state. Does not connect to Bluetooth."
        ),
        input_schema=_object_schema(),
        annotations=_annotations(
            read_only=True, destructive=False, idempotent=True, open_world=False
        ),
        handler="_tool_lights",
    ),
    ToolSpec(
        name="status",
        title="Read physical state",
        description=(
            "Query the physical state of fixtures (target may be a fixture id, key, "
            "name, group id/name or 'all'). Connects to Bluetooth as needed and "
            "updates the engine's last-known-state cache. A missed reply is returned "
            "as unknown state, not as success."
        ),
        input_schema=_object_schema(
            {"target": _target_schema("Fixture, group or 'all'. Defaults to 'all'.")}
        ),
        annotations=_annotations(
            read_only=False, destructive=False, idempotent=True, open_world=True
        ),
        handler="_tool_status",
    ),
    ToolSpec(
        name="connect",
        title="Connect Bluetooth",
        description=(
            "Connect the shared engine's native BLE transport. Never happens "
            "automatically at MCP startup. Returns the real connection state; a "
            "failure is reported as an error, not as connected."
        ),
        input_schema=_object_schema(),
        annotations=_annotations(
            read_only=False, destructive=False, idempotent=True, open_world=True
        ),
        handler="_tool_connect",
    ),
    ToolSpec(
        name="disconnect",
        title="Disconnect Bluetooth",
        description=(
            "Stop the native transport and the SDK bridge, releasing Bluetooth. "
            "Returns the resulting connection state."
        ),
        input_schema=_object_schema(),
        annotations=_annotations(
            read_only=False, destructive=False, idempotent=True, open_world=True
        ),
        handler="_tool_disconnect",
    ),
    ToolSpec(
        name="scan",
        title="Scan nearby mesh devices",
        description=(
            "Scan for nearby Amaran mesh devices through the native backend. Does not "
            "connect and does not modify lights."
        ),
        input_schema=_object_schema(),
        annotations=_annotations(
            read_only=True, destructive=False, idempotent=True, open_world=True
        ),
        handler="_tool_scan",
    ),
    ToolSpec(
        name="network_create",
        title="Create local network",
        description=(
            "Create the local mesh network and bootstrap the private vendor catalog. "
            "The optional name is a display name only. Fails if a network already "
            "exists; no device is provisioned."
        ),
        input_schema=_object_schema(
            {
                "name": _string_schema(
                    "Optional network display name.", max_length=512
                )
            }
        ),
        annotations=_annotations(
            read_only=False, destructive=False, idempotent=False, open_world=False
        ),
        handler="_tool_network_create",
    ),
    ToolSpec(
        name="devices_scan",
        title="Scan unprovisioned devices",
        description=(
            "Run the SDK scan for unprovisioned devices. Requires an existing local "
            "network and connects Bluetooth. Returns safe device_ref entries; it does "
            "not provision anything."
        ),
        input_schema=_object_schema(),
        annotations=_annotations(
            read_only=True, destructive=False, idempotent=True, open_world=True
        ),
        handler="_tool_devices_scan",
    ),
    ToolSpec(
        name="devices_pair",
        title="Pair a device",
        description=(
            "Provision a device_ref returned by devices_scan, optionally name it, and "
            "save the new fixture. Requires confirm=true; there is no default. This "
            "is a physical provisioning write; unknown outcomes preserve the local "
            "record and must be reconciled before retrying."
        ),
        input_schema=_object_schema(
            {
                "device_ref": _string_schema(
                    "Device reference from devices_scan.", max_length=128
                ),
                "name": _string_schema(
                    "Optional fixture display name.", max_length=512
                ),
                "confirm": _confirm_schema(),
            },
            required=("device_ref", "confirm"),
        ),
        annotations=_annotations(
            read_only=False, destructive=True, idempotent=False, open_world=True
        ),
        handler="_tool_devices_pair",
    ),
    ToolSpec(
        name="devices_rename",
        title="Rename a fixture",
        description=(
            "Rename a configured fixture in the local store. Does not connect "
            "Bluetooth and does not change the physical device."
        ),
        input_schema=_object_schema(
            {
                "id": _string_schema("Fixture id.", max_length=128),
                "name": _string_schema("New fixture display name.", max_length=512),
            },
            required=("id", "name"),
        ),
        annotations=_annotations(
            read_only=False, destructive=False, idempotent=True, open_world=False
        ),
        handler="_tool_devices_rename",
    ),
    ToolSpec(
        name="devices_remove",
        title="Remove and reset a device",
        description=(
            "Reset the physical node and remove its local fixture record. Requires "
            "confirm=true; there is no default. This is destructive; on an unknown "
            "reset outcome the local record is preserved for reconciliation."
        ),
        input_schema=_object_schema(
            {
                "id": _string_schema("Fixture id.", max_length=128),
                "confirm": _confirm_schema(),
            },
            required=("id", "confirm"),
        ),
        annotations=_annotations(
            read_only=False, destructive=True, idempotent=False, open_world=True
        ),
        handler="_tool_devices_remove",
    ),
    ToolSpec(
        name="devices_forget",
        title="Forget a local fixture",
        description=(
            "Remove only the local fixture record without resetting the physical "
            "node. Requires confirm=true; there is no default. This is destructive "
            "to local data and leaves the device provisioned on the mesh."
        ),
        input_schema=_object_schema(
            {
                "id": _string_schema("Fixture id.", max_length=128),
                "confirm": _confirm_schema(),
            },
            required=("id", "confirm"),
        ),
        annotations=_annotations(
            read_only=False, destructive=True, idempotent=False, open_world=False
        ),
        handler="_tool_devices_forget",
    ),
    ToolSpec(
        name="control",
        title="Control lights",
        description=(
            "Set light output. Native modes: power (on), brightness (brightness), cct "
            "(cct, brightness, optional gm) and hsi (hue, saturation, brightness). "
            "Advanced modes: rgb, effect (effect SDK method), fan, boost and identify "
            "(parameters object). target defaults to 'all'. The engine validates the "
            "mode-specific fields and returns its real error; no value is silently "
            "clamped. This changes physical light output."
        ),
        input_schema=_object_schema(
            {
                "mode": _string_schema(
                    "Control mode.",
                    enum=CONTROL_MODES,
                ),
                "target": _target_schema("Fixture, group or 'all'. Defaults to 'all'."),
                "on": _boolean_schema("Power state for mode='power'."),
                "brightness": _number_schema(
                    "Brightness percent 0..100 for brightness, cct and hsi.",
                    minimum=0,
                    maximum=100,
                ),
                "cct": _number_schema(
                    "Colour temperature in kelvin for mode='cct'.",
                    minimum=1000,
                    maximum=20000,
                ),
                "hue": _number_schema(
                    "Hue in degrees 0..360 for mode='hsi'.",
                    minimum=0,
                    maximum=360,
                ),
                "saturation": _number_schema(
                    "Saturation percent 0..100 for mode='hsi'.",
                    minimum=0,
                    maximum=100,
                ),
                "gm": _number_schema(
                    "Signed green/magenta offset for mode='cct'; the native transport "
                    "validates the supported range."
                ),
                "effect": _string_schema(
                    "SDK effect method name for mode='effect'. The engine rejects names "
                    "that are not supported.",
                    max_length=128,
                ),
                "parameters": _free_object_schema(
                    "Exact SDK parameters for rgb, effect, fan, boost or identify."
                ),
                "readback": _boolean_schema(
                    "Ask the native transport to verify physical state after the command."
                ),
            },
            required=("mode",),
        ),
        annotations=_annotations(
            read_only=False, destructive=False, idempotent=True, open_world=True
        ),
        handler="_tool_control",
    ),
    ToolSpec(
        name="import_desktop",
        title="Import desktop data",
        description=(
            "One-time import of fixtures, mesh configuration and saved collections "
            "from the amaran Desktop database. The source database is read-only and "
            "preserved; matching local saved data may be replaced. Does not connect "
            "to Bluetooth."
        ),
        input_schema=_object_schema(
            {
                "path": _string_schema(
                    "Optional path to amaran.db or its directory. Omit to auto-detect.",
                    max_length=4096,
                )
            }
        ),
        annotations=_annotations(
            read_only=False, destructive=True, idempotent=True, open_world=False
        ),
        handler="_tool_import_desktop",
    ),
    ToolSpec(
        name="collection_list",
        title="List saved collections",
        description=(
            "List saved groups, scenes, presets, quick actions and workspaces. Omit "
            "kind to return all collections; provide kind to return one collection."
        ),
        input_schema=_object_schema(
            {"kind": _kind_schema("Optional collection kind.")}
        ),
        annotations=_annotations(
            read_only=True, destructive=False, idempotent=True, open_world=False
        ),
        handler="_tool_collection_list",
    ),
    ToolSpec(
        name="collection_put",
        title="Create or replace saved item",
        description=(
            "Create or replace a saved collection item. item must contain id and name "
            "plus the kind-specific fields (fixture_ids for groups/scenes, control for "
            "presets, controls for quick_actions, layout for workspaces). The engine "
            "validates every reference and returns its real error."
        ),
        input_schema=_object_schema(
            {
                "kind": _kind_schema("Collection kind."),
                "item": _free_object_schema("Saved item object."),
            },
            required=("kind", "item"),
        ),
        annotations=_annotations(
            read_only=False, destructive=False, idempotent=True, open_world=False
        ),
        handler="_tool_collection_put",
    ),
    ToolSpec(
        name="collection_delete",
        title="Delete saved item",
        description=(
            "Delete a saved collection item by kind and id. The engine enforces "
            "referential rules and returns its real error."
        ),
        input_schema=_object_schema(
            {
                "kind": _kind_schema("Collection kind."),
                "id": _string_schema("Saved item id.", max_length=128),
            },
            required=("kind", "id"),
        ),
        annotations=_annotations(
            read_only=False, destructive=True, idempotent=True, open_world=False
        ),
        handler="_tool_collection_delete",
    ),
    ToolSpec(
        name="collection_apply",
        title="Apply saved item",
        description=(
            "Apply a saved preset or quick action to a target (default 'all'). "
            "Changes physical light output. The engine returns the real result."
        ),
        input_schema=_object_schema(
            {
                "kind": _kind_schema("Collection kind."),
                "id": _string_schema("Saved item id.", max_length=128),
                "target": _target_schema("Fixture, group or 'all'. Defaults to 'all'."),
            },
            required=("kind", "id"),
        ),
        annotations=_annotations(
            read_only=False, destructive=False, idempotent=True, open_world=True
        ),
        handler="_tool_collection_apply",
    ),
    ToolSpec(
        name="firmware_check",
        title="Check firmware",
        description=(
            "Check authentic vendor firmware and fixture hardware metadata. May use "
            "vendor network lookups and SDK radio reads, but never downloads or "
            "flashes. Returns flashed=false."
        ),
        input_schema=_object_schema(
            {
                "target": _target_schema(
                    "Fixture, group or 'all'. Defaults to 'all'."
                ),
                "fixture_ids": _fixture_ids_schema(),
                "component": _component_schema(FIRMWARE_COMPONENTS),
                "components": _components_schema(FIRMWARE_COMPONENTS),
                "language": _language_schema(),
            }
        ),
        annotations=_annotations(
            read_only=True, destructive=False, idempotent=True, open_world=True
        ),
        handler="_tool_firmware_check",
    ),
    ToolSpec(
        name="firmware_download",
        title="Download firmware",
        description=(
            "Download authentic vendor packages into private app data. This never "
            "flashes. Returns flashed=false and the verified artifact paths reported "
            "by the engine. Select component or components."
        ),
        input_schema=_object_schema(
            {
                "target": _target_schema(
                    "Fixture, group or 'all'. Defaults to 'all'."
                ),
                "fixture_ids": _fixture_ids_schema(),
                "component": _component_schema(FIRMWARE_COMPONENTS),
                "components": _components_schema(FIRMWARE_COMPONENTS),
                "language": _language_schema(),
            }
        ),
        annotations=_annotations(
            read_only=False, destructive=False, idempotent=True, open_world=True
        ),
        handler="_tool_firmware_download",
    ),
    ToolSpec(
        name="firmware_prepare",
        title="Prepare firmware update",
        description=(
            "Validate downloaded artifacts and fixture metadata and return exact SDK "
            "update plans. Requires confirm=true; there is no default. This never "
            "flashes and never queues an update. Use the normal update path only; "
            "legacy updateOtaBle options remain available through glam_request."
        ),
        input_schema=_object_schema(
            {
                "target": _target_schema(
                    "Fixture, group or 'all'. Defaults to 'all'."
                ),
                "fixture_ids": _fixture_ids_schema(),
                "component": _component_schema(FIRMWARE_INSTALL_COMPONENTS),
                "components": _components_schema(FIRMWARE_INSTALL_COMPONENTS),
                "confirm": _confirm_schema(),
                "allow_reinstall": _boolean_schema(
                    "Allow installing the same version. Defaults to false."
                ),
                "allow_downgrade": _boolean_schema(
                    "Allow installing an older version. Defaults to false."
                ),
                "version": _version_schema(),
                "sha256": _sha256_schema(),
            },
            required=("confirm",),
        ),
        annotations=_annotations(
            read_only=False, destructive=False, idempotent=True, open_world=True
        ),
        handler="_tool_firmware_prepare",
    ),
    ToolSpec(
        name="firmware_update",
        title="Queue firmware update",
        description=(
            "Validate downloaded artifacts and queue a sequential background firmware "
            "update job. Requires confirm=true; there is no default. Returns a queued "
            "job, not completion. Poll jobs; use jobs_verify for the expected-version "
            "readback. Physical OTA may be destructive or unconfirmed. Legacy "
            "updateOtaBle options remain available through glam_request."
        ),
        input_schema=_object_schema(
            {
                "target": _target_schema(
                    "Fixture, group or 'all'. Defaults to 'all'."
                ),
                "fixture_ids": _fixture_ids_schema(),
                "component": _component_schema(FIRMWARE_INSTALL_COMPONENTS),
                "components": _components_schema(FIRMWARE_INSTALL_COMPONENTS),
                "confirm": _confirm_schema(),
                "allow_reinstall": _boolean_schema(
                    "Allow installing the same version. Defaults to false."
                ),
                "allow_downgrade": _boolean_schema(
                    "Allow installing an older version. Defaults to false."
                ),
                "version": _version_schema(),
                "sha256": _sha256_schema(),
            },
            required=("confirm",),
        ),
        annotations=_annotations(
            read_only=False, destructive=True, idempotent=False, open_world=True
        ),
        handler="_tool_firmware_update",
    ),
    ToolSpec(
        name="sdk_catalog",
        title="SDK operation catalog",
        description=(
            "Return the typed MeshSDK operation catalog with exact parameter schemas. "
            "Use it before sdk_call for advanced device operations."
        ),
        input_schema=_object_schema(),
        annotations=_annotations(
            read_only=True, destructive=False, idempotent=True, open_world=False
        ),
        handler="_tool_sdk_catalog",
    ),
    ToolSpec(
        name="effects_list",
        title="List supported effects",
        description=(
            "List supported effect ids per fixture from cached capabilities. Does not "
            "connect Bluetooth and does not change fixtures."
        ),
        input_schema=_object_schema(
            {"target": _target_schema("Fixture, group or 'all'. Defaults to 'all'.")}
        ),
        annotations=_annotations(
            read_only=True, destructive=False, idempotent=True, open_world=False
        ),
        handler="_tool_effects_list",
    ),
    ToolSpec(
        name="sdk_call",
        title="Call MeshSDK method",
        description=(
            "Call one typed MeshSDK method with the exact parameters from sdk_catalog. "
            "Can pair, update, reset or otherwise change devices. Some methods "
            "(firmwareUpdate, updateOtaBle) return a queued job, not a completed "
            "result; poll the jobs tool for progress and the final state. Prefer "
            "firmware_update for a verified plan with jobs_verify support."
        ),
        input_schema=_object_schema(
            {
                "method": _string_schema(
                    "MeshSDK method name.",
                    max_length=128,
                    pattern=r"^[A-Za-z0-9_.-]+$",
                ),
                "params": _free_object_schema("Exact SDK parameter object."),
            },
            required=("method",),
        ),
        annotations=_annotations(
            read_only=False, destructive=True, idempotent=False, open_world=True
        ),
        handler="_tool_sdk_call",
    ),
    ToolSpec(
        name="jobs",
        title="Long-running jobs",
        description=(
            "List engine jobs, or read one job by id. States are queued, running, "
            "succeeded, failed and unconfirmed. queued or running has not completed; "
            "succeeded means the SDK reported completion; failed and unconfirmed are "
            "not success. Active jobs include the SDK progress object when available. "
            "Use jobs_verify for a high-level firmware_update job's expected-version "
            "readback."
        ),
        input_schema=_object_schema(
            {"id": _string_schema("Optional job id.", max_length=128)}
        ),
        annotations=_annotations(
            read_only=True, destructive=False, idempotent=True, open_world=False
        ),
        handler="_tool_jobs",
    ),
    ToolSpec(
        name="jobs_verify",
        title="Verify firmware job",
        description=(
            "Run a fresh SDK expected-version readback for a completed job created by "
            "firmware_update and update its verification state. Connects radio but "
            "never flashes or writes a light. Only succeeded with matching fresh "
            "versions; mismatch, missing readback or an unconfirmed job is not "
            "success."
        ),
        input_schema=_object_schema(
            {"id": _string_schema("Firmware job id.", max_length=128)},
            required=("id",),
        ),
        annotations=_annotations(
            read_only=True, destructive=False, idempotent=True, open_world=True
        ),
        handler="_tool_jobs_verify",
    ),
    ToolSpec(
        name="jobs_cancel",
        title="Cancel firmware job",
        description=(
            "Request cancellation of a queued or running firmware job. Queued work "
            "does not start; running batches stop before subsequent steps and request "
            "the matching SDK transfer stop. cancel_requested is not proof that the "
            "current transfer stopped. Read jobs for cancelled, partial or unconfirmed outcomes."
        ),
        input_schema=_object_schema(
            {"id": _string_schema("Firmware job id.", max_length=128)},
            required=("id",),
        ),
        annotations=_annotations(
            read_only=False, destructive=True, idempotent=True, open_world=True
        ),
        handler="_tool_jobs_cancel",
    ),
    ToolSpec(
        name="jobs_wait",
        title="Wait for firmware job",
        description=(
            "Wait for an existing firmware job without polling. Timing out or "
            "disconnecting the client does not cancel the update. wait_completed "
            "means the engine task ended, not that firmware installation succeeded; "
            "inspect state and verification."
        ),
        input_schema=_object_schema({
            "id": _string_schema("Firmware job id.", max_length=128),
            "timeout": _integer_schema("Seconds to wait; defaults to 900.", minimum=1, maximum=1800),
        }, required=("id",)),
        annotations=_annotations(read_only=True, destructive=False, idempotent=True, open_world=False),
        handler="_tool_jobs_wait",
    ),
    ToolSpec(
        name="settings_get",
        title="Read settings",
        description=(
            "Read the safe local engine settings. Sensitive settings are omitted by "
            "the engine."
        ),
        input_schema=_object_schema(),
        annotations=_annotations(
            read_only=True, destructive=False, idempotent=True, open_world=False
        ),
        handler="_tool_settings_get",
    ),
    ToolSpec(
        name="settings_set",
        title="Write settings",
        description=(
            "Write local engine settings. values must be an object; the engine "
            "validates keys and values and returns the safe resulting settings."
        ),
        input_schema=_object_schema(
            {"values": _free_object_schema("Setting name to JSON value.")},
            required=("values",),
        ),
        annotations=_annotations(
            read_only=False, destructive=False, idempotent=True, open_world=False
        ),
        handler="_tool_settings_set",
    ),
    ToolSpec(
        name="account_status",
        title="Account status",
        description=(
            "Read the saved vendor account state: configured, signed in, masked user, "
            "session presence and cloud capabilities. With verify=true, check the "
            "saved session with the vendor (network) and report verified=true. Never "
            "returns tokens or OpenAPI keys."
        ),
        input_schema=_object_schema(
            {
                "verify": _boolean_schema(
                    "Check the saved session with the vendor. Defaults to false."
                )
            }
        ),
        annotations=_annotations(
            read_only=True, destructive=False, idempotent=True, open_world=True
        ),
        handler="_tool_account_status",
    ),
    ToolSpec(
        name="account_import",
        title="Import desktop account",
        description=(
            "Import the current user and session from the amaran Desktop user.json "
            "into the private app account store. overwrite=false refuses if account "
            "data already exists; overwrite=true replaces it. The desktop file is "
            "read-only and no vendor network call is made."
        ),
        input_schema=_object_schema(
            {
                "overwrite": _boolean_schema(
                    "Replace existing account data. Defaults to false."
                )
            }
        ),
        annotations=_annotations(
            read_only=False, destructive=True, idempotent=False, open_world=False
        ),
        handler="_tool_account_import",
    ),
    ToolSpec(
        name="account_login",
        title="Sign in with password",
        description=(
            "Sign in to the vendor account with a password and save the session in "
            "the private app store. The password is a write-only secret and is never "
            "echoed or logged. Returns masked identity/session state, never tokens."
        ),
        input_schema=_object_schema(
            {
                "account": _string_schema(
                    "Email address or phone number.", max_length=256
                ),
                "password": _string_schema(
                    "Password. Write-only secret; never returned.",
                    max_length=512,
                    write_only=True,
                ),
                "region": _region_schema(),
                "is_phone": _boolean_schema(
                    "Treat account as a phone number. Defaults to false."
                ),
            },
            required=("account", "password"),
        ),
        annotations=_annotations(
            read_only=False, destructive=False, idempotent=False, open_world=True
        ),
        handler="_tool_account_login",
    ),
    ToolSpec(
        name="account_code",
        title="Sign in with verification code",
        description=(
            "Request a verification code (request=true) or sign in with a delivered "
            "code and save the session. Provide request=true to send; otherwise "
            "provide code. The code is a write-only secret and is never echoed or "
            "logged. Returns masked identity/session state, never tokens."
        ),
        input_schema=_object_schema(
            {
                "account": _string_schema(
                    "Email address or phone number.", max_length=256
                ),
                "code": _string_schema(
                    "Verification code. Write-only secret; never returned.",
                    max_length=64,
                    write_only=True,
                ),
                "request": _boolean_schema(
                    "Request a new verification code instead of signing in."
                ),
                "purpose": _string_schema(
                    "Code purpose when request=true.",
                    enum=("login", "register", "reset"),
                ),
                "region": _region_schema(),
                "is_phone": _boolean_schema(
                    "Treat account as a phone number. Defaults to false."
                ),
            },
            required=("account",),
        ),
        annotations=_annotations(
            read_only=False, destructive=False, idempotent=False, open_world=True
        ),
        handler="_tool_account_code",
    ),
    ToolSpec(
        name="account_refresh",
        title="Refresh account session",
        description=(
            "Refresh the saved vendor session and update the private account store. "
            "Requires an existing signed-in account; never returns tokens."
        ),
        input_schema=_object_schema(),
        annotations=_annotations(
            read_only=False, destructive=False, idempotent=False, open_world=True
        ),
        handler="_tool_account_refresh",
    ),
    ToolSpec(
        name="account_logout",
        title="Sign out",
        description=(
            "Sign out by removing the saved session and any private cloud snapshot. "
            "clear_identity=false retains the saved identity; true also removes the "
            "private account file. No vendor call is made."
        ),
        input_schema=_object_schema(
            {
                "clear_identity": _boolean_schema(
                    "Remove the saved identity as well as the session. Defaults to false."
                )
            }
        ),
        annotations=_annotations(
            read_only=False, destructive=True, idempotent=True, open_world=False
        ),
        handler="_tool_account_logout",
    ),
    ToolSpec(
        name="cloud_import_list",
        title="List cloud imports",
        description=(
            "List vendor cloud mesh import files and importable counts for the "
            "signed-in account. Read-only; import confirmation and all cloud writes "
            "remain unsupported."
        ),
        input_schema=_object_schema(),
        annotations=_annotations(
            read_only=True, destructive=False, idempotent=True, open_world=True
        ),
        handler="_tool_cloud_import_list",
    ),
    ToolSpec(
        name="cloud_sync_pull",
        title="Pull cloud snapshot",
        description=(
            "Read the vendor cloud aggregate snapshot for the signed-in account. "
            "Optional update-time filters are non-negative integers and default to "
            "0. store_raw=true also writes the raw response to private app data. "
            "Cloud sync push and import confirmation remain unsupported."
        ),
        input_schema=_object_schema(
            {
                **{
                    key: _integer_schema(
                        f"{key} filter; defaults to 0.", minimum=0
                    )
                    for key in CLOUD_UPDATE_TIME_KEYS
                },
                "store_raw": _boolean_schema(
                    "Store the raw response in private app data. Defaults to false."
                ),
            }
        ),
        annotations=_annotations(
            read_only=False, destructive=False, idempotent=True, open_world=True
        ),
        handler="_tool_cloud_sync_pull",
    ),
    ToolSpec(
        name="glam_request",
        title="Raw engine request",
        description=(
            "Explicit escape hatch: send any action supported by the control engine "
            "with its args object. The action and args are passed through unchanged; "
            "unknown actions return the engine's actual unknown_action error. Use it "
            "for legacy native BLE transport options, firmware artifact/legacy "
            "transport arguments, or other actions without a typed tool. Treat this "
            "tool as destructive because the action's semantics are not known in "
            "advance. Prefer the typed tools."
        ),
        input_schema=_object_schema(
            {
                "action": _string_schema(
                    "Engine action name.",
                    max_length=128,
                    pattern=r"^[A-Za-z0-9_.-]+$",
                ),
                "args": _free_object_schema("Engine action arguments."),
            },
            required=("action",),
        ),
        annotations=_annotations(
            read_only=False, destructive=True, idempotent=False, open_world=True
        ),
        handler="_tool_glam_request",
    ),
)

TOOL_BY_NAME: dict[str, ToolSpec] = {tool.name: tool for tool in TOOLS}


# ---------------------------------------------------------------------------
# Resources
# ---------------------------------------------------------------------------

RESOURCES: tuple[dict[str, str], ...] = (
    {
        "uri": "glam://snapshot",
        "name": "snapshot",
        "title": "Glam engine snapshot",
        "description": "Complete secret-free engine snapshot as JSON.",
        "mimeType": "application/json",
    },
    {
        "uri": "glam://lights",
        "name": "lights",
        "title": "Glam fixtures",
        "description": "Configured fixtures and their last known state as JSON.",
        "mimeType": "application/json",
    },
    {
        "uri": "glam://collections",
        "name": "collections",
        "title": "Glam saved collections",
        "description": "Saved groups, scenes, presets, quick actions and workspaces.",
        "mimeType": "application/json",
    },
    {
        "uri": "glam://settings",
        "name": "settings",
        "title": "Glam settings",
        "description": "Safe local engine settings, with sensitive values omitted.",
        "mimeType": "application/json",
    },
    {
        "uri": "glam://jobs",
        "name": "jobs",
        "title": "Glam engine jobs",
        "description": "Queued, running, succeeded, failed and unconfirmed jobs.",
        "mimeType": "application/json",
    },
)

RESOURCE_BY_URI: dict[str, dict[str, str]] = {
    resource["uri"]: resource for resource in RESOURCES
}


# ---------------------------------------------------------------------------
# Errors and redaction
# ---------------------------------------------------------------------------

_ASSIGNMENT_RE = re.compile(
    r"(?i)\b(net[_-]?key|app[_-]?key|api[_-]?key|device[_-]?key|"
    r"private[_-]?key|session[_-]?key|access[_-]?token|refresh[_-]?token|"
    r"auth[_-]?token|client[_-]?secret|token|secret|password|passwd|"
    r"passphrase|authorization)\b[\"']?(\s*[:=]\s*)"
    r"(?:\"[^\"]*\"|'[^']*'|[^\s,;]+)"
)
_BEARER_RE = re.compile(r"(?i)\b(bearer|basic)\s+[A-Za-z0-9._~+/=-]{8,}")
_MAC_RE = re.compile(r"(?i)\b[0-9a-f]{2}(?:[:\-][0-9a-f]{2}){5}\b")
_LONG_HEX_RE = re.compile(r"(?i)\b[0-9a-f]{32,}\b")
_SAFE_CODE_RE = re.compile(r"^[A-Za-z0-9_.-]{1,64}$")


class _ClientGone(Exception):
    """The MCP client closed its end of the stdio stream."""


class ProtocolFault(Exception):
    """A JSON-RPC protocol error, returned as an error response."""

    def __init__(self, code: int, message: str, data: object | None = None):
        super().__init__(message)
        self.code = code
        self.message = message
        self.data = data


class ToolFailure(Exception):
    """A tool execution error, returned in a CallToolResult with isError."""

    def __init__(self, code: str, message: str):
        super().__init__(message)
        self.code = code
        self.message = message


def _safe_code(value: object) -> str:
    if isinstance(value, str) and _SAFE_CODE_RE.fullmatch(value):
        return value
    return "operation_failed"


def _safe_echo(value: object, limit: int = 80) -> str:
    if not isinstance(value, str):
        return "?"
    text = "".join(ch if 32 <= ord(ch) < 127 else " " for ch in value).strip()
    text = _BEARER_RE.sub(lambda match: f"{match.group(1)} <redacted>", text)
    text = _ASSIGNMENT_RE.sub(
        lambda match: f"{match.group(1)}{match.group(2)}<redacted>", text
    )
    text = _MAC_RE.sub("<redacted>", text)
    text = _LONG_HEX_RE.sub("<redacted>", text)
    if len(text) > limit:
        text = text[: limit - 3] + "..."
    return text or "?"


def _reject_json_constant(value: str) -> None:
    raise ValueError(f"invalid JSON constant: {value}")


def _check_payload(value: dict[str, Any]) -> None:
    try:
        encoded = json.dumps(
            value, ensure_ascii=False, allow_nan=False, separators=(",", ":")
        ).encode("utf-8")
    except (TypeError, ValueError):
        raise ToolFailure(
            "invalid_arguments", "Arguments must be finite JSON values"
        ) from None
    if len(encoded) > MAX_ARGUMENT_BYTES:
        raise ToolFailure(
            "invalid_arguments",
            f"Arguments exceed the {MAX_ARGUMENT_BYTES // 1024} KiB limit",
        )


# ---------------------------------------------------------------------------
# Input validation
# ---------------------------------------------------------------------------


def _validate_schema(
    schema: dict[str, Any], value: object, path: str
) -> list[str]:
    """Validate the small JSON Schema subset used by TOOLS.

    Error messages describe the expected shape and never echo a submitted
    value, so secrets cannot leak through validation errors.
    """

    if "const" in schema and value != schema["const"]:
        return [f"{path} must be {json.dumps(schema['const'])}"]

    error_type = schema.get("type")
    if error_type == "object":
        if not isinstance(value, dict):
            return [f"{path} must be an object"]
        errors: list[str] = []
        properties = schema.get("properties") or {}
        for required in schema.get("required") or []:
            if required not in value:
                errors.append(f"{path}.{required} is required")
        additional = schema.get("additionalProperties", True)
        for key, item in value.items():
            key_text = "".join(
                ch if 32 <= ord(ch) < 127 else " " for ch in str(key)
            )[:64]
            child_path = f"{path}.{key_text}"
            if key in properties:
                errors.extend(_validate_schema(properties[key], item, child_path))
            elif additional is False:
                errors.append(f"{child_path} is not a supported argument")
            elif isinstance(additional, dict):
                errors.extend(_validate_schema(additional, item, child_path))
        if schema.get("enum") is not None and value not in schema["enum"]:
            errors.append(f"{path} has an unsupported value")
        return errors

    if error_type == "string":
        if not isinstance(value, str):
            return [f"{path} must be a string"]
        errors = []
        minimum = schema.get("minLength")
        maximum = schema.get("maxLength")
        if isinstance(minimum, int) and len(value) < minimum:
            errors.append(f"{path} must be at least {minimum} character(s)")
        if isinstance(maximum, int) and len(value) > maximum:
            errors.append(f"{path} must be at most {maximum} character(s)")
        pattern = schema.get("pattern")
        if isinstance(pattern, str) and re.fullmatch(pattern, value) is None:
            errors.append(f"{path} has an invalid format")
        if schema.get("enum") is not None and value not in schema["enum"]:
            allowed = ", ".join(str(item) for item in schema["enum"])
            errors.append(f"{path} must be one of: {allowed}")
        return errors

    if error_type in {"number", "integer"}:
        valid = not isinstance(value, bool) and isinstance(value, (int, float))
        if error_type == "integer":
            valid = valid and isinstance(value, int)
        if not valid:
            article = "an" if error_type == "integer" else "a"
            kind = "integer" if error_type == "integer" else "number"
            return [f"{path} must be {article} {kind}"]
        if isinstance(value, float) and not math.isfinite(value):
            return [f"{path} must be finite"]
        errors = []
        minimum = schema.get("minimum")
        maximum = schema.get("maximum")
        if isinstance(minimum, (int, float)) and value < minimum:
            errors.append(f"{path} must be at least {minimum:g}")
        if isinstance(maximum, (int, float)) and value > maximum:
            errors.append(f"{path} must be at most {maximum:g}")
        if schema.get("enum") is not None and value not in schema["enum"]:
            errors.append(f"{path} has an unsupported value")
        return errors

    if error_type == "boolean":
        if not isinstance(value, bool):
            return [f"{path} must be a boolean"]
        if schema.get("enum") is not None and value not in schema["enum"]:
            return [f"{path} has an unsupported value"]
        return []

    if error_type == "array":
        if not isinstance(value, list):
            return [f"{path} must be an array"]
        errors = []
        minimum = schema.get("minItems")
        maximum = schema.get("maxItems")
        if isinstance(minimum, int) and len(value) < minimum:
            errors.append(f"{path} must contain at least {minimum} item(s)")
        if isinstance(maximum, int) and len(value) > maximum:
            errors.append(f"{path} must contain at most {maximum} item(s)")
        items = schema.get("items")
        if isinstance(items, dict):
            for index, item in enumerate(value):
                errors.extend(
                    _validate_schema(items, item, f"{path}[{index}]")
                )
        return errors

    if schema.get("enum") is not None and value not in schema["enum"]:
        return [f"{path} has an unsupported value"]
    return []


# ---------------------------------------------------------------------------
# Result rendering
# ---------------------------------------------------------------------------


def _dump(value: object) -> str:
    return json.dumps(value, indent=2, ensure_ascii=False, allow_nan=False)


def _firmware_selection(arguments: dict[str, Any]) -> dict[str, Any]:
    values: dict[str, Any] = {}
    for key in ("target", "fixture_ids", "component", "components", "language"):
        if key in arguments:
            values[key] = arguments[key]
    values.setdefault("target", "all")
    return values


def _firmware_plan_args(arguments: dict[str, Any]) -> dict[str, Any]:
    values = _firmware_selection(arguments)
    for key in (
        "confirm",
        "allow_reinstall",
        "allow_downgrade",
        "version",
        "sha256",
    ):
        if key in arguments:
            values[key] = arguments[key]
    return values


_JOB_ACTIVE_STATES = {"queued", "running"}
_JOB_TERMINAL_STATES = {"succeeded", "failed", "unconfirmed", "partial", "cancelled"}


def _looks_like_job(value: dict[str, Any]) -> bool:
    return "job_id" in value or ("method" in value and "started_at" in value)


def _job_notes(value: dict[str, Any]) -> list[str]:
    """Human-readable notes that never turn an incomplete job into success."""

    notes: list[str] = []
    job_like = _looks_like_job(value)
    state = value.get("state") if job_like else None
    if isinstance(state, str) and state in _JOB_ACTIVE_STATES:
        identifier = value.get("job_id") or value.get("id")
        label = f"Operation {identifier}" if identifier else "Operation"
        notes.append(
            f"{label} is {state}; it has not completed. Use the jobs tool to read "
            "its progress and result."
        )
    elif state == "failed":
        notes.append(
            "Operation failed; inspect the job error and result. This is not a "
            "success."
        )
    elif state == "unconfirmed":
        notes.append(
            "Operation is unconfirmed; the SDK did not confirm physical completion. "
            "This is not a success."
        )
    elif state == "partial":
        notes.append(
            "Only the attempted firmware steps were verified. The remaining "
            "steps were not run; the full batch did not succeed."
        )
    elif state == "cancelled":
        notes.append("Operation was cancelled before starting any firmware step.")
    elif isinstance(state, str) and state not in _JOB_TERMINAL_STATES:
        notes.append(
            f"Operation state is {state}; it is not a confirmed success."
        )

    terminal = isinstance(state, str) and state in _JOB_TERMINAL_STATES
    if (
        job_like
        and value.get("completed") is False
        and not terminal
        and not any("has not completed" in note for note in notes)
    ):
        notes.append("The operation has not completed.")

    jobs = value.get("jobs")
    jobs_container = isinstance(jobs, list) and (
        "connection" in value or "fixtures" in value or set(value) == {"jobs"}
    )
    if jobs_container:
        active = 0
        failed = 0
        unconfirmed = 0
        partial = 0
        for job in jobs:
            if not isinstance(job, dict):
                continue
            job_state = job.get("state")
            if isinstance(job_state, str) and job_state in _JOB_ACTIVE_STATES:
                active += 1
            elif job_state == "failed":
                failed += 1
            elif job_state == "unconfirmed":
                unconfirmed += 1
            elif job_state == "partial":
                partial += 1
            elif (
                job.get("completed") is False
                and not (
                    isinstance(job_state, str)
                    and job_state in _JOB_TERMINAL_STATES
                )
            ):
                active += 1
        if active:
            notes.append(
                f"{active} operation(s) are queued or running and have not "
                "completed. Use the jobs tool to read progress and results."
            )
        if failed:
            notes.append(
                f"{failed} operation(s) failed; inspect each job error. This is not "
                "a success."
            )
        if unconfirmed:
            notes.append(
                f"{unconfirmed} operation(s) are unconfirmed; physical completion "
                "was not confirmed. This is not a success."
            )
        if partial:
            notes.append(
                f"{partial} operation(s) stopped after verified partial completion; "
                "remaining steps were not run."
            )
    return notes


def _success_result(value: object) -> dict[str, Any]:
    if not isinstance(value, dict):
        value = {"result": value}
    notes = _job_notes(value)
    if value.get("flashed") is False:
        notes.append("No firmware was flashed.")
    content: list[dict[str, str]] = [
        {"type": "text", "text": note} for note in notes
    ]
    content.append({"type": "text", "text": _dump(value)})
    return {"content": content, "structuredContent": value, "isError": False}


# ---------------------------------------------------------------------------
# Server
# ---------------------------------------------------------------------------


class MCPServer:
    """A single MCP stdio session backed by the shared control engine."""

    def __init__(
        self,
        home: Path | None = None,
        *,
        reader: BinaryIO | None = None,
        writer: BinaryIO | None = None,
    ):
        self.home = Path(home) if home is not None else app_home()
        self.reader = reader if reader is not None else sys.stdin.buffer
        self.writer = writer if writer is not None else sys.stdout.buffer
        self.initialized = False
        self.initialized_notification = False
        self.client_name: str | None = None

    # -- transport ---------------------------------------------------------

    def serve(self) -> int:
        try:
            while True:
                raw = self._read_line()
                if raw is None:
                    return 0
                if not raw.strip():
                    continue
                self._handle_line(raw)
        except _ClientGone:
            return 0
        except KeyboardInterrupt:
            return 0
        except OSError:
            return 0

    def _read_line(self) -> bytes | None:
        raw = self.reader.readline(MAX_LINE_BYTES + 1)
        if not raw:
            return None
        if len(raw) > MAX_LINE_BYTES:
            if not raw.endswith(b"\n"):
                while True:
                    chunk = self.reader.readline(MAX_LINE_BYTES + 1)
                    if not chunk or chunk.endswith(b"\n"):
                        break
            self._send_error(
                None,
                -32600,
                f"Request exceeds the {MAX_LINE_BYTES // (1024 * 1024)} MiB limit",
            )
            return b""
        return raw

    def _write(self, message: dict[str, Any]) -> None:
        try:
            payload = json.dumps(
                message,
                ensure_ascii=False,
                allow_nan=False,
                separators=(",", ":"),
            ).encode("utf-8")
        except (TypeError, ValueError):
            identifier = message.get("id")
            payload = json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": identifier,
                    "error": {"code": -32603, "message": "Internal error"},
                },
                separators=(",", ":"),
            ).encode("utf-8")
        try:
            self.writer.write(payload + b"\n")
            self.writer.flush()
        except (BrokenPipeError, OSError):
            raise _ClientGone from None

    def _send_result(self, identifier: object, result: object) -> None:
        self._write({"jsonrpc": "2.0", "id": identifier, "result": result})

    def _send_error(
        self,
        identifier: object,
        code: int,
        message: str,
        data: object | None = None,
    ) -> None:
        error: dict[str, Any] = {"code": code, "message": message}
        if data is not None:
            error["data"] = data
        self._write({"jsonrpc": "2.0", "id": identifier, "error": error})

    # -- message handling --------------------------------------------------

    def _handle_line(self, raw: bytes) -> None:
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError:
            self._send_error(None, -32700, "Parse error")
            return
        try:
            message = json.loads(text, parse_constant=_reject_json_constant)
        except (json.JSONDecodeError, ValueError, RecursionError):
            self._send_error(None, -32700, "Parse error")
            return
        try:
            self._handle_message(message)
        except _ClientGone:
            raise
        except Exception as exc:  # last resort: never leak a traceback to stdout
            _stderr(f"mcp: internal error ({type(exc).__name__})")

    def _handle_message(self, message: object) -> None:
        if not isinstance(message, dict):
            self._send_error(None, -32600, "Invalid request")
            return

        has_id = "id" in message
        identifier = message.get("id") if has_id else None
        if has_id and not _valid_id(identifier):
            self._send_error(None, -32600, "Invalid request id")
            return

        if not has_id:
            method = message.get("method")
            if method is not None:
                # A method without an id is a notification.  It never receives a
                # response, even when the rest of the notification is malformed.
                if isinstance(method, str) and 1 <= len(method) <= 128:
                    self._handle_notification(method)
                return
            if "result" in message or "error" in message:
                return  # response to a request this server never sends
            self._send_error(None, -32600, "Invalid request")
            return

        if message.get("jsonrpc") != "2.0":
            self._send_error(identifier, -32600, "Invalid JSON-RPC version")
            return

        method = message.get("method")
        if method is None:
            if "result" in message or "error" in message:
                return  # response to a request this server never sends
            self._send_error(identifier, -32600, "Invalid request")
            return
        if not isinstance(method, str) or not 1 <= len(method) <= 128:
            self._send_error(identifier, -32600, "Invalid method")
            return

        if "params" in message and not isinstance(message["params"], dict):
            self._send_error(identifier, -32602, "params must be an object")
            return
        params = message.get("params") or {}

        try:
            result = self._dispatch_request(method, params)
        except ProtocolFault as exc:
            self._send_error(identifier, exc.code, exc.message, exc.data)
        except _ClientGone:
            raise
        except Exception as exc:
            _stderr(f"mcp: request failed ({type(exc).__name__})")
            self._send_error(identifier, -32603, "Internal error")
        else:
            self._send_result(identifier, result)

    def _handle_notification(self, method: str) -> None:
        # Notifications never receive a response, including unknown ones.
        if method == "notifications/initialized":
            if self.initialized:
                self.initialized_notification = True
            return
        if method == "notifications/cancelled":
            return
        return

    def _dispatch_request(self, method: str, params: dict[str, Any]) -> object:
        if method == "initialize":
            if self.initialized:
                raise ProtocolFault(-32600, "Session is already initialized")
            return self._initialize(params)
        if method == "ping":
            return {}
        if not self.initialized:
            raise ProtocolFault(
                -32600, "Server is not initialized; send initialize first"
            )
        if method == "tools/list":
            return self._tools_list(params)
        if method == "tools/call":
            return self._tools_call(params)
        if method == "resources/list":
            return self._resources_list(params)
        if method == "resources/read":
            return self._resources_read(params)
        if method == "resources/templates/list":
            return self._resource_templates_list(params)
        raise ProtocolFault(-32601, f"Method not found: {_safe_echo(method)}")

    # -- lifecycle ---------------------------------------------------------

    def _initialize(self, params: dict[str, Any]) -> dict[str, Any]:
        protocol = params.get("protocolVersion")
        if not isinstance(protocol, str) or not 1 <= len(protocol) <= 64:
            raise ProtocolFault(
                -32602,
                "initialize.params.protocolVersion must be a string",
            )
        capabilities = params.get("capabilities")
        if not isinstance(capabilities, dict):
            raise ProtocolFault(
                -32602, "initialize.params.capabilities must be an object"
            )
        client_info = params.get("clientInfo")
        if not isinstance(client_info, dict):
            raise ProtocolFault(
                -32602, "initialize.params.clientInfo must be an object"
            )
        name = client_info.get("name")
        version = client_info.get("version")
        if not isinstance(name, str) or not 1 <= len(name) <= 256:
            raise ProtocolFault(
                -32602, "initialize.params.clientInfo.name must be a string"
            )
        if not isinstance(version, str) or not 1 <= len(version) <= 256:
            raise ProtocolFault(
                -32602, "initialize.params.clientInfo.version must be a string"
            )

        self.initialized = True
        self.client_name = _safe_echo(name, 128)
        # The requested version is negotiated per the MCP lifecycle: if it is
        # not supported, the server responds with the version it does support.
        return {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {
                "tools": {"listChanged": False},
                "resources": {"subscribe": False, "listChanged": False},
            },
            "serverInfo": {
                "name": SERVER_NAME,
                "title": SERVER_TITLE,
                "version": SERVER_VERSION,
            },
            "instructions": INSTRUCTIONS,
        }

    # -- tools -------------------------------------------------------------

    def _tools_list(self, params: dict[str, Any]) -> dict[str, Any]:
        cursor = params.get("cursor")
        if cursor is not None:
            if not isinstance(cursor, str) or len(cursor) > 512:
                raise ProtocolFault(-32602, "Invalid cursor")
            if cursor:
                raise ProtocolFault(-32602, "Invalid cursor")
        return {"tools": [_tool_json(tool) for tool in TOOLS]}

    def _tools_call(self, params: dict[str, Any]) -> dict[str, Any]:
        name = params.get("name")
        if not isinstance(name, str) or not 1 <= len(name) <= 128:
            raise ProtocolFault(-32602, "tools/call requires a tool name")
        arguments = params.get("arguments", {})
        if not isinstance(arguments, dict):
            raise ProtocolFault(
                -32602, "tools/call arguments must be an object"
            )
        spec = TOOL_BY_NAME.get(name)
        if spec is None:
            raise ProtocolFault(-32602, f"Unknown tool: {_safe_echo(name)}")

        errors = _validate_schema(spec.input_schema, arguments, "arguments")
        if errors:
            return self._tool_error("invalid_arguments", "; ".join(errors[:4]))

        try:
            handler = getattr(self, spec.handler)
            value = handler(arguments)
            return _success_result(value)
        except ToolFailure as exc:
            return self._tool_error(exc.code, exc.message)
        except RemoteError as exc:
            return self._tool_error(exc.code, str(exc))
        except TimeoutError:
            return self._tool_error(
                "timeout", "The operation did not complete before its deadline"
            )
        except OSError:
            return self._tool_error(
                "engine_unavailable", "The control engine is not reachable"
            )
        except ValueError as exc:
            return self._tool_error("invalid_argument", str(exc))
        except Exception as exc:
            _stderr(f"mcp: tool {spec.name} failed ({type(exc).__name__})")
            return self._tool_error("operation_failed", "The operation failed")

    def _tool_error(self, code: str, message: object) -> dict[str, Any]:
        safe_code = _safe_code(code)
        safe_message = self._redact(message)
        structured = {"error": {"code": safe_code, "message": safe_message}}
        return {
            "content": [
                {"type": "text", "text": f"Error ({safe_code}): {safe_message}"}
            ],
            "structuredContent": structured,
            "isError": True,
        }

    def _redact(self, message: object) -> str:
        text = message if isinstance(message, str) else str(message)
        text = "".join(" " if ord(ch) < 32 else ch for ch in text)
        home = str(self.home)
        if len(home) > 4:
            text = text.replace(home, "<AMARAN_HOME>")
        text = _BEARER_RE.sub(lambda match: f"{match.group(1)} <redacted>", text)
        text = _ASSIGNMENT_RE.sub(
            lambda match: f"{match.group(1)}{match.group(2)}<redacted>", text
        )
        text = _MAC_RE.sub("<redacted>", text)
        text = _LONG_HEX_RE.sub("<redacted>", text)
        if len(text) > MAX_MESSAGE_CHARS:
            text = text[: MAX_MESSAGE_CHARS - 3] + "..."
        return text

    # -- typed tool handlers ----------------------------------------------

    def _tool_snapshot(self, arguments: dict[str, Any]) -> object:
        return self._call("snapshot", timeout=45)

    def _tool_lights(self, arguments: dict[str, Any]) -> dict[str, Any]:
        snapshot = self._call("snapshot", timeout=45)
        return {"fixtures": snapshot.get("fixtures", [])}

    def _tool_status(self, arguments: dict[str, Any]) -> dict[str, Any]:
        target = arguments.get("target", "all")
        results = self._call("status", {"target": target}, timeout=60)
        return {"target": target, "results": results}

    def _tool_connect(self, arguments: dict[str, Any]) -> object:
        return self._call("connect", timeout=60)

    def _tool_disconnect(self, arguments: dict[str, Any]) -> object:
        return self._call("disconnect", timeout=20)

    def _tool_scan(self, arguments: dict[str, Any]) -> object:
        result = self._call("scan", timeout=60)
        return {"devices": result} if isinstance(result, list) else result

    def _tool_network_create(self, arguments: dict[str, Any]) -> object:
        values: dict[str, Any] = {}
        if "name" in arguments:
            values["name"] = arguments["name"]
        return self._call("network.create", values, timeout=45)

    def _tool_devices_scan(self, arguments: dict[str, Any]) -> object:
        return self._call("devices.scan", timeout=120)

    def _tool_devices_pair(self, arguments: dict[str, Any]) -> object:
        values: dict[str, Any] = {
            "device_ref": arguments["device_ref"],
            "confirm": arguments["confirm"],
        }
        if "name" in arguments:
            values["name"] = arguments["name"]
        return self._call("devices.pair", values, timeout=120)

    def _tool_devices_rename(self, arguments: dict[str, Any]) -> object:
        return self._call(
            "devices.rename",
            {"id": arguments["id"], "name": arguments["name"]},
            timeout=45,
        )

    def _tool_devices_remove(self, arguments: dict[str, Any]) -> object:
        return self._call(
            "devices.remove",
            {"id": arguments["id"], "confirm": arguments["confirm"]},
            timeout=120,
        )

    def _tool_devices_forget(self, arguments: dict[str, Any]) -> object:
        return self._call(
            "devices.forget",
            {"id": arguments["id"], "confirm": arguments["confirm"]},
            timeout=45,
        )

    def _tool_control(self, arguments: dict[str, Any]) -> object:
        values: dict[str, Any] = {"target": arguments.get("target", "all")}
        for key in (
            "mode",
            "on",
            "brightness",
            "cct",
            "hue",
            "saturation",
            "gm",
            "effect",
            "parameters",
            "readback",
        ):
            if key in arguments:
                values[key] = arguments[key]
        return self._call("control", values, timeout=120)

    def _tool_import_desktop(self, arguments: dict[str, Any]) -> object:
        values: dict[str, Any] = {}
        if "path" in arguments:
            values["path"] = arguments["path"]
        return self._call("import_desktop", values, timeout=120)

    def _tool_collection_list(self, arguments: dict[str, Any]) -> dict[str, Any]:
        snapshot = self._call("snapshot", timeout=45)
        kind = arguments.get("kind")
        if kind is not None:
            return {"kind": kind, "items": snapshot.get(kind, [])}
        return {name: snapshot.get(name, []) for name in COLLECTION_KINDS}

    def _tool_collection_put(self, arguments: dict[str, Any]) -> object:
        return self._call(
            "collection.put",
            {"kind": arguments["kind"], "item": arguments["item"]},
            timeout=30,
        )

    def _tool_collection_delete(self, arguments: dict[str, Any]) -> object:
        return self._call(
            "collection.delete",
            {"kind": arguments["kind"], "id": arguments["id"]},
            timeout=30,
        )

    def _tool_collection_apply(self, arguments: dict[str, Any]) -> object:
        return self._call(
            "collection.apply",
            {
                "kind": arguments["kind"],
                "id": arguments["id"],
                "target": arguments.get("target", "all"),
            },
            timeout=120,
        )

    def _tool_firmware_check(self, arguments: dict[str, Any]) -> object:
        return self._call(
            "firmware.check", _firmware_selection(arguments), timeout=120
        )

    def _tool_firmware_download(self, arguments: dict[str, Any]) -> object:
        return self._call(
            "firmware.download", _firmware_selection(arguments), timeout=120
        )

    def _tool_firmware_prepare(self, arguments: dict[str, Any]) -> object:
        return self._call(
            "firmware.prepare", _firmware_plan_args(arguments), timeout=120
        )

    def _tool_firmware_update(self, arguments: dict[str, Any]) -> object:
        return self._call(
            "firmware.update", _firmware_plan_args(arguments), timeout=120
        )

    def _tool_sdk_catalog(self, arguments: dict[str, Any]) -> object:
        return self._call("sdk.catalog", timeout=60)

    def _tool_effects_list(self, arguments: dict[str, Any]) -> object:
        return self._call(
            "effects.list",
            {"target": arguments.get("target", "all")},
            timeout=45,
        )

    def _tool_sdk_call(self, arguments: dict[str, Any]) -> object:
        return self._call(
            "sdk.call",
            {
                "method": arguments["method"],
                "params": arguments.get("params", {}),
            },
            timeout=120,
        )

    def _tool_jobs(self, arguments: dict[str, Any]) -> object:
        if "id" in arguments:
            return self._call("jobs.get", {"id": arguments["id"]}, timeout=30)
        result = self._call("jobs.get", timeout=30)
        return {"jobs": result} if isinstance(result, list) else result


    def _tool_jobs_verify(self, arguments: dict[str, Any]) -> object:
        return self._call("jobs.verify", {"id": arguments["id"]}, timeout=120)

    def _tool_jobs_cancel(self, arguments: dict[str, Any]) -> object:
        return self._call("jobs.cancel", {"id": arguments["id"]}, timeout=30)

    def _tool_jobs_wait(self, arguments: dict[str, Any]) -> object:
        seconds = arguments.get("timeout", 900)
        return self._call("jobs.wait", {"id": arguments["id"], "timeout": seconds}, timeout=seconds + 5)

    def _tool_settings_get(self, arguments: dict[str, Any]) -> dict[str, Any]:
        snapshot = self._call("snapshot", timeout=45)
        return {"settings": snapshot.get("settings", {})}

    def _tool_settings_set(self, arguments: dict[str, Any]) -> object:
        return self._call(
            "settings.set", {"values": arguments["values"]}, timeout=30
        )

    def _tool_account_status(self, arguments: dict[str, Any]) -> object:
        values: dict[str, Any] = {}
        if "verify" in arguments:
            values["verify"] = arguments["verify"]
        return self._call("account.status", values, timeout=60)

    def _tool_account_import(self, arguments: dict[str, Any]) -> object:
        values: dict[str, Any] = {}
        if "overwrite" in arguments:
            values["overwrite"] = arguments["overwrite"]
        return self._call("account.import", values, timeout=45)

    def _tool_account_login(self, arguments: dict[str, Any]) -> object:
        values: dict[str, Any] = {
            "account": arguments["account"],
            "password": arguments["password"],
        }
        if "region" in arguments:
            values["region"] = arguments["region"]
        if "is_phone" in arguments:
            values["is_phone"] = arguments["is_phone"]
        return self._call("account.login", values, timeout=120)

    def _tool_account_code(self, arguments: dict[str, Any]) -> object:
        values: dict[str, Any] = {"account": arguments["account"]}
        for key in ("code", "request", "purpose", "region", "is_phone"):
            if key in arguments:
                values[key] = arguments[key]
        return self._call("account.code", values, timeout=120)

    def _tool_account_refresh(self, arguments: dict[str, Any]) -> object:
        return self._call("account.refresh", timeout=120)

    def _tool_account_logout(self, arguments: dict[str, Any]) -> object:
        values: dict[str, Any] = {}
        if "clear_identity" in arguments:
            values["clear_identity"] = arguments["clear_identity"]
        return self._call("account.logout", values, timeout=30)

    def _tool_cloud_import_list(self, arguments: dict[str, Any]) -> object:
        return self._call("cloud.import_list", timeout=120)

    def _tool_cloud_sync_pull(self, arguments: dict[str, Any]) -> object:
        values: dict[str, Any] = {}
        for key in CLOUD_UPDATE_TIME_KEYS:
            if key in arguments:
                values[key] = arguments[key]
        if "store_raw" in arguments:
            values["store_raw"] = arguments["store_raw"]
        return self._call("cloud.sync_pull", values, timeout=120)

    def _tool_glam_request(self, arguments: dict[str, Any]) -> object:
        action = arguments["action"]
        values = arguments.get("args", {})
        return self._call(action, values, timeout=120)

    # -- resources ---------------------------------------------------------

    def _resources_list(self, params: dict[str, Any]) -> dict[str, Any]:
        cursor = params.get("cursor")
        if cursor is not None:
            if not isinstance(cursor, str) or len(cursor) > 512:
                raise ProtocolFault(-32602, "Invalid cursor")
            if cursor:
                raise ProtocolFault(-32602, "Invalid cursor")
        return {"resources": [dict(resource) for resource in RESOURCES]}

    def _resource_templates_list(
        self, params: dict[str, Any]
    ) -> dict[str, Any]:
        cursor = params.get("cursor")
        if cursor is not None and (not isinstance(cursor, str) or cursor):
            raise ProtocolFault(-32602, "Invalid cursor")
        return {"resourceTemplates": []}

    def _resources_read(self, params: dict[str, Any]) -> dict[str, Any]:
        uri = params.get("uri")
        if not isinstance(uri, str) or not 1 <= len(uri) <= 2048:
            raise ProtocolFault(-32602, "resources/read requires a uri string")
        if uri not in RESOURCE_BY_URI:
            raise ProtocolFault(-32002, "Resource not found")

        try:
            snapshot = self._call("snapshot", timeout=45)
        except ToolFailure as exc:
            raise ProtocolFault(
                -32603, exc.message, {"code": _safe_code(exc.code)}
            ) from None
        except RemoteError as exc:
            raise ProtocolFault(
                -32603,
                self._redact(str(exc)),
                {"code": _safe_code(exc.code)},
            ) from None
        except TimeoutError:
            raise ProtocolFault(
                -32603,
                "The control engine did not respond before its deadline",
                {"code": "timeout"},
            ) from None
        except OSError:
            raise ProtocolFault(
                -32603,
                "The control engine is not reachable",
                {"code": "engine_unavailable"},
            ) from None

        if uri == "glam://snapshot":
            value: object = snapshot
        elif uri == "glam://lights":
            value = {"fixtures": snapshot.get("fixtures", [])}
        elif uri == "glam://collections":
            value = {
                name: snapshot.get(name, []) for name in COLLECTION_KINDS
            }
        elif uri == "glam://settings":
            value = {"settings": snapshot.get("settings", {})}
        else:  # glam://jobs
            value = {"jobs": snapshot.get("jobs", [])}

        try:
            text = _dump(value)
        except (TypeError, ValueError):
            raise ProtocolFault(-32603, "Resource could not be encoded") from None
        return {
            "contents": [
                {"uri": uri, "mimeType": "application/json", "text": text}
            ]
        }

    # -- engine bridge -----------------------------------------------------

    def _call(
        self,
        action: str,
        args: dict[str, Any] | None = None,
        *,
        timeout: float = 45,
    ) -> object:
        values = {} if args is None else args
        _check_payload(values)
        try:
            return request(action, values, home=self.home, timeout=timeout)
        except (FileNotFoundError, ConnectionRefusedError):
            pass
        except RemoteError:
            raise
        except OSError:
            raise

        # The engine is started lazily.  start_daemon only performs a ping and
        # launches the local engine process; it never connects to Bluetooth.
        try:
            start_daemon(self.home)
        except RemoteError:
            raise ToolFailure(
                "engine_unavailable", "The control engine could not be started"
            ) from None
        except (OSError, ValueError):
            raise ToolFailure(
                "engine_unavailable", "The control engine could not be started"
            ) from None

        try:
            return request(action, values, home=self.home, timeout=timeout)
        except (FileNotFoundError, ConnectionRefusedError):
            raise ToolFailure(
                "engine_unavailable", "The control engine is not reachable"
            ) from None


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------


def _valid_id(value: object) -> bool:
    if isinstance(value, bool):
        return False
    if isinstance(value, int):
        return True
    if isinstance(value, str):
        return len(value) <= 512
    return False


def _tool_json(tool: ToolSpec) -> dict[str, Any]:
    return {
        "name": tool.name,
        "title": tool.title,
        "description": tool.description,
        "inputSchema": tool.input_schema,
        "annotations": tool.annotations,
    }


def _stderr(message: str) -> None:
    try:
        sys.stderr.write(message.rstrip("\n") + "\n")
        sys.stderr.flush()
    except Exception:
        pass


def main(home: Path | str | None = None) -> int:
    """Run the MCP stdio server until stdin closes or the client disconnects."""

    server = MCPServer(Path(home) if home is not None else None)
    return server.serve()


__all__ = ["MCPServer", "PROTOCOL_VERSION", "TOOLS", "main"]


if __name__ == "__main__":
    raise SystemExit(main())
