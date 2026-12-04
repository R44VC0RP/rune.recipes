"""One local engine owns Bluetooth; the Rune window and CLI are clients."""

import asyncio
import contextlib
import fcntl
import inspect
import json
import logging
import os
import signal
import sys
import time
import uuid
from datetime import datetime, timezone
from pathlib import Path

from .rpc import MAX_FRAME, app_home

log = logging.getLogger("amaran.engine")
KINDS = {"groups", "scenes", "presets", "quick_actions", "workspaces"}
DEFAULT_SETTINGS = {"auto_connect": False, "openapi_enabled": False, "theme": "system"}


class ActionError(ValueError):
    def __init__(self, code: str, message: str):
        self.code = code
        super().__init__(message)


class Engine:
    def __init__(self, home: Path):
        from .store import Store
        self.home = home
        self.store = Store(home)
        self.transport = None
        self.sdk = None
        self.account = None
        self.devices = None
        self.firmware = None
        self.openapi_server = None
        self.openapi_error = None
        self.openapi_closing = set()
        self.connection = {"state": "disconnected", "error": None, "backend": None}
        self.lock = asyncio.Lock()
        self.shutdown = asyncio.Event()
        self.revision = 0
        self.instance_id = uuid.uuid4().hex
        self.last_activity = time.monotonic()
        self.jobs = {}
        self.job_tasks = {}
        self.job_plans = {}

    def _update_sdk_connection(self) -> None:
        if not self.sdk:
            return
        sdk_state = self.sdk.state
        self.connection = {
            "state": "connected" if sdk_state.get("connected") else "sdk_ready",
            "backend": "sdk",
            "error": sdk_state.get("connect_error") or sdk_state.get("error"),
            "initialized": sdk_state.get("initialized"),
            "connected": sdk_state.get("connected", False),
        }

    def snapshot(self) -> dict:
        self.last_activity = time.monotonic()
        if self.transport and not self.transport.connected and self.connection.get("state") == "connected":
            self.connection = {"state": "disconnected", "error": self.transport.connection_error,
                               "backend": "native"}
        if self.sdk:
            self._update_sdk_connection()
        self._refresh_jobs()
        result = self.store.snapshot()
        from .effects import supported_effect_types
        for fixture in result["fixtures"]:
            caps = fixture.get("capabilities") or {}
            caps["effects"] = list(supported_effect_types(caps))
            fixture["capabilities"] = caps
            result["capabilities"]["fixtures"][fixture["id"]] = caps
        mesh = self.store.mesh_config()
        result["network"] = {"configured": bool(mesh.get("netKey") and mesh.get("appKey")),
                             "name": mesh.get("meshName") or "Lighting network"}
        result["settings"] = {**DEFAULT_SETTINGS, **result.get("settings", {})}
        result.update(connection=dict(self.connection), version="0.2.0", revision=self.revision,
                      engine_id=self.instance_id,
                      jobs=list(self.jobs.values()),
                      openapi={"listening": self.openapi_server is not None, "host": "127.0.0.1",
                               "port": 33782, "error": self.openapi_error})
        result.setdefault("capabilities", {})["full_parity_verified"] = False
        result["capabilities"]["cloud_required"] = False
        return result

    @staticmethod
    def _cancel_state(job, transfer_started):
        # An earlier successful batch step makes a later cancelled step
        # partial even when that current transfer never started.
        steps = job.get("result", {}).get("steps", [])
        earlier_succeeded = any(
            isinstance(step.get("response"), dict)
            and step["response"].get("success") is True
            for step in steps[:-1]
        )
        return "partial" if transfer_started is True or earlier_succeeded else "cancelled"

    def _refresh_jobs(self):
        if not self.sdk:
            return
        progress = self.sdk.progress
        jobs = list(self.jobs.values())
        newest = max(
            jobs,
            key=lambda job: (str(job.get("started_at") or ""), str(job.get("id") or "")),
            default=None,
        )
        candidates = [
            job for job in jobs
            if job["state"] in {"running", "unconfirmed"}
            and job.get("cancel_requested")
            and (job.get("current_method") or job.get("method")) == progress.get("method")
            and progress.get("cancelled") is True
            and progress.get("completed") is True
            and progress.get("active") is False
        ]
        # Only the newest, unambiguous operation may consume a verified
        # cancellation. An older unconfirmed job must never claim a newer
        # operation's proof merely because the method name matches.
        exact_cancel_job = (
            candidates[0] if len(candidates) == 1 and candidates[0] is newest else None
        )
        for job in jobs:
            method = job.get("current_method") or job.get("method")
            if not method or progress.get("method") != method:
                continue
            # Never paint an older unconfirmed job with a newer operation's
            # progress; only the newest operation owns the current snapshot.
            if job is newest and (
                job["state"] == "running"
                or (job["state"] == "unconfirmed" and job.get("cancel_requested"))
            ):
                job["progress"] = progress
            # A timed-out task can end before the worker proves the native OTA
            # engine idle. Consume that verified cancellation even after the
            # original task/future is gone; an unverified timeout stays.
            if job is exact_cancel_job:
                job["state"] = self._cancel_state(job, progress.get("transfer_started"))
                job["cancel_native_verified"] = True
                job["cancel"] = {"reason": progress.get("cancel_reason"),
                                 "native": progress.get("native")}
                job["progress"] = progress
                job["result"].update(
                    completed=True, success=False,
                    unattempted=max(0, len(self.job_plans.get(job["id"], []))
                                    - len(job["result"]["steps"])),
                )
                job["error"] = None
                self.revision += 1

    async def _disconnect(self):
        # Drop cached bindings even if adapter cleanup fails, so a local
        # removal cannot leave an old transport controlling forgotten lights.
        transport, self.transport = self.transport, None
        sdk, self.sdk = self.sdk, None
        try:
            if transport:
                await transport.disconnect()
        finally:
            try:
                if sdk:
                    await sdk.stop()
            finally:
                self.connection = {"state": "disconnected", "error": None, "backend": None}
                self.revision += 1

    async def _connect(self):
        if self.transport and self.transport.connected:
            return dict(self.connection)
        if self.sdk:
            await self.sdk.stop()
            self.sdk = None
        from .transport import Transport
        self.connection = {"state": "connecting", "error": None, "backend": "native"}
        self.revision += 1
        transport = None
        try:
            transport = Transport(self.store.mesh_config(), self.home)
            await asyncio.wait_for(transport.connect(), timeout=40)
        except BaseException:
            if transport:
                with contextlib.suppress(Exception):
                    await transport.disconnect()
            self.connection = {"state": "disconnected", "error": "Bluetooth connection failed", "backend": "native"}
            self.revision += 1
            raise
        self.transport = transport
        self.connection = {"state": "connected", "error": None, "backend": "native"}
        self.revision += 1
        return dict(self.connection)

    def _targets(self, target: str) -> list[dict]:
        snapshot = self.store.snapshot()
        fixtures = snapshot.get("fixtures", [])
        if target.lower() in ("all", "*", ""):
            return fixtures
        for group in snapshot.get("groups", []) + snapshot.get("scenes", []):
            if target in (group.get("id"), group.get("name")):
                ids = set(group.get("fixture_ids", []))
                return [fixture for fixture in fixtures if fixture["id"] in ids]
        exact = [f for f in fixtures if target in (f["id"], f.get("key"), f["name"])]
        if exact:
            return exact
        matches = [f for f in fixtures if target.casefold() in f["name"].casefold()
                   or target.casefold() in f.get("key", "").casefold()]
        if not matches:
            raise ActionError("not_found", "No fixture or group matches that target")
        return matches

    async def _status(self, target: str = "all"):
        fixtures = self._targets(target)
        if not fixtures:
            return []
        if self.sdk and self.sdk.running:
            results = []
            for fixture in fixtures:
                state = None
                failure = None
                try:
                    reply = await self._sdk_call("getCurrentMenu", {"address": fixture["address"], "timeout": 3})
                    state = reply.get("state")
                except Exception as exc:
                    failure = error_response(None, exc)["error"]
                    self.store.update_fixture_state(fixture["id"], None)
                row = {"id": fixture["id"], "key": fixture.get("key"), "state": state}
                if failure:
                    row["error"] = failure
                results.append(row)
            return results
        await self._connect()
        if target.lower() in {"all", "*", ""}:
            results = await self.transport.status("all")
        else:
            results = []
            for fixture in fixtures:
                results.extend(await self.transport.status(fixture.get("key", fixture["id"])))
        known = {f["id"] for f in fixtures}
        for row in results:
            if row["id"] not in known:
                continue
            state = row.get("state")
            if state is not None:
                state.setdefault("observed_at", datetime.now(timezone.utc).isoformat())
            # A missed reply is unknown, not a fresh online status.
            self.store.update_fixture_state(row["id"], state)
        self.revision += 1
        return results

    async def _sdk_call(self, method: str, params: dict, *, cancel_if=None):
        from .sdk_catalog import method as sdk_method
        entry = sdk_method(method)
        if entry is None:
            raise ActionError("unknown_method", "Unknown SDK method")
        if not entry.get("callable"):
            raise ActionError("unsupported_method", entry.get("unsupportedReason") or "This method is managed by the engine")
        if entry.get("requiresConfirm") and params.get("confirm") is not True:
            raise ActionError("confirmation_required", f"{method} requires confirm=true")
        if method == "stopScan" and self.sdk is None:
            return {"accepted": True, "completed": True, "already_stopped": True}
        if self.transport:
            await self.transport.disconnect()
            self.transport = None
        if self.sdk is None:
            from .sdk import SDKBridge
            self.sdk = SDKBridge(self.home, self.store.mesh_config())
            try:
                await self.sdk.start()
            except BaseException:
                with contextlib.suppress(Exception):
                    await self.sdk.stop()
                self.sdk = None
                self.connection = {"state": "disconnected", "error": "SDK startup failed", "backend": "sdk"}
                raise
        self.connection = {"state": "sdk_ready", "error": None, "backend": "sdk"}
        if cancel_if is not None and cancel_if():
            raise ActionError("cancelled_before_start", "Firmware update was cancelled before sending")
        result = (await self.sdk.call(method, params, cancel_if=cancel_if)
                  if cancel_if is not None else await self.sdk.call(method, params))
        if method == "getCurrentMenu":
            from .telemetry import normalize_menu
            address = params.get("address")
            state = normalize_menu(result, address=address)
            fixture = next((f for f in self.store.snapshot()["fixtures"] if f.get("address") == address), None)
            if fixture:
                # This is a complete current-mode observation, not a partial
                # patch; discard stale values belonging to an older mode.
                self.store.update_fixture_state(fixture["id"], None)
                if state is not None:
                    self.store.update_fixture_state(fixture["id"], state)
            result["state"] = state
        if method in {"provisionDevice", "fastProvisionDevice"} and result.get("success") is True:
            private_path = self.sdk.private_config_path
            if not private_path:
                raise ActionError("persistence_failed", "The device paired but its private configuration was not saved")
            path = Path(private_path).resolve()
            if not path.is_relative_to((self.home / "runtime").resolve()) or path.stat().st_size > 8 * 1024 * 1024:
                raise ActionError("invalid_config", "The SDK returned an invalid private configuration location")
            config = json.loads(path.read_text())
            result["stored"] = self.store.apply_sdk_config(config)
            # Preserve the newly paired configuration when the bridge is restarted.
            self.sdk.config = self.store.mesh_config()
        result.pop("private_config_path", None)
        self.revision += 1
        return result

    @staticmethod
    def _sdk_basic_command(fact, plan):
        """Map a validated basic plan onto the proven SDK command schema."""
        if plan.mode == "power":
            return "sendOnOffCommand", {
                "address": fact.address,
                "isOn": plan.values["on"],
            }
        if plan.mode == "brightness":
            return "sendBrightnessCommand", {
                "address": fact.address,
                "intensity": plan.values["intensity"],
            }
        if plan.mode == "cct":
            # Proven vendor encodings: cct is kelvin/10, gm is
            # (canonical gm + 10) * 10 with the green-side flag cleared.
            return "sendCCTCommand", {
                "address": fact.address,
                "cct": (int(plan.values["cct"]) + 5) // 10,
                "intensity": plan.values["intensity"],
                "gm": (int(plan.values["gm"]) + 10) * 10,
                "gm_flag": 0,
            }
        if plan.mode == "hsi":
            # SDK packet layout: hue<<53, sat<<46, intensity<<62 / >>2,
            # cmd 0x81; cct=0, gm=0, gm_flag=0 add zero bits and match
            # telink.hsi exactly. Do not use the CCT neutral gm=100 here.
            return "sendHSICommand", {
                "address": fact.address,
                "hue": round(plan.values["hue"]),
                "sat": round(plan.values["saturation"]),
                "intensity": plan.values["intensity"],
                "cct": 0,
                "gm": 0,
                "gm_flag": 0,
            }
        raise ActionError(
            "unsupported_mode",
            f"Basic SDK routing does not support mode {plan.mode!r}",
        )

    async def _sdk_basic_output(self, label, prepared, warnings, *, readback):
        """Send validated basic commands over the running SDK connection.

        One output row matches the native result shape. Readback, when asked,
        uses fresh getCurrentMenu queries only; the write is never resent.
        """
        from .transport import Transport, TransportError

        mode = prepared[0][1].mode
        destination_count = len(prepared)
        sent_count = 0
        for fact, plan, _ in prepared:
            method, params = self._sdk_basic_command(fact, plan)
            try:
                reply = await self._sdk_call(method, params)
            except Exception as exc:
                raise TransportError(
                    "send_failed",
                    f"The SDK confirmed acceptance for {sent_count} of {destination_count} "
                    "destination(s). The current destination's outcome is unknown; no command was retried.",
                    partial={
                        "sent_count": sent_count,
                        "destination_count": destination_count,
                    },
                ) from exc
            if reply.get("accepted") is not True:
                raise TransportError(
                    "sdk_rejected",
                    f"The SDK did not accept {method} for {fact.key!r}; "
                    f"command was sent to {sent_count} of {destination_count} "
                    "destination(s).",
                    partial={
                        "sent_count": sent_count,
                        "destination_count": destination_count,
                    },
                )
            sent_count += 1
        result = {
            "target": label,
            "mode": mode,
            "targets": [{"id": fact.id, "key": fact.key} for fact, _, _ in prepared],
            "sent": True,
            "sent_count": sent_count,
            "acknowledged": None,
            "readback": None,
            "readback_attempted": False,
            "readback_complete": False,
        }
        if mode in ("cct", "hsi"):
            result["capability_known"] = not warnings
            if warnings:
                result["capability_warnings"] = warnings
        if not readback:
            return result

        result["readback_attempted"] = True
        states, complete = await self._sdk_settled_states(
            [(fact, plan) for fact, plan, _ in prepared]
        )
        items = []
        all_match = True
        has_unknown = False
        for fact, plan, _ in prepared:
            state = states.get(fact.address)
            match = Transport.matches_menu(plan, state) if state is not None else None
            if match is not True:
                all_match = False
            if match is None:
                has_unknown = True
            items.append(
                {
                    "id": fact.id,
                    "key": fact.key,
                    "state": Transport.readback_state(state),
                    "matches": match,
                }
            )
        result["readback"] = items
        result["readback_complete"] = complete
        if complete and not has_unknown:
            result["acknowledged"] = all_match
        return result

    async def _sdk_settled_states(self, pairs):
        """Fresh, bounded getCurrentMenu queries until every setting is seen.

        The first sweep is allowed the native status window; later sweeps only
        re-query fixtures still missing or mismatched. No control write is
        repeated. ``complete`` follows the native readback rule: the final
        attempt observed every still-outstanding fixture, even if it mismatched.
        """
        from .transport import (
            READBACK_SETTLE_ATTEMPTS,
            READBACK_SETTLE_GAP,
            READBACK_SETTLE_TOTAL,
            READBACK_SETTLE_WINDOW,
            STATUS_REQUEST_GAP,
            STATUS_TIMEOUT,
            Transport,
        )

        states = {}
        pending = list(pairs)
        initial_cadence = max(0, len(pairs) - 1) * STATUS_REQUEST_GAP
        deadline = time.monotonic() + initial_cadence + READBACK_SETTLE_TOTAL
        complete = False
        attempt = 0
        while pending and attempt < READBACK_SETTLE_ATTEMPTS:
            if attempt:
                pause = min(
                    READBACK_SETTLE_GAP,
                    max(0.0, deadline - time.monotonic()),
                )
                if pause:
                    await asyncio.sleep(pause)
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                break
            observed = {}
            for fact, plan in list(pending):
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    break
                if attempt == 0:
                    request_timeout = min(STATUS_TIMEOUT, remaining)
                else:
                    # The retry request window may never exceed what is left
                    # of the one shared settle budget. The bridge adds its own
                    # timeout reserve and can reconnect, so the hard bound is
                    # the outer wait_for below, not this request parameter.
                    request_timeout = min(READBACK_SETTLE_WINDOW, remaining)
                if request_timeout <= 0:
                    break
                try:
                    reply = await asyncio.wait_for(
                        self._sdk_call(
                            "getCurrentMenu",
                            {"address": fact.address, "timeout": request_timeout},
                        ),
                        timeout=remaining,
                    )
                except asyncio.TimeoutError:
                    # Hard cutoff: keep every earlier observation, but the
                    # fixture remains pending so the result is incomplete.
                    continue
                except Exception:
                    continue
                state = reply.get("state")
                if isinstance(state, dict):
                    observed[fact.address] = state
                    states[fact.address] = state
            pending = [
                (fact, plan)
                for fact, plan in pending
                if fact.address not in observed
                or Transport.matches_menu(plan, observed[fact.address]) is not True
            ]
            complete = all(fact.address in observed for fact, _ in pending)
            attempt += 1
        return states, complete

    async def _control(self, args: dict):
        mode = args.get("mode")
        target = args.get("target", "all")
        if not isinstance(target, str) or not isinstance(mode, str):
            raise ActionError("invalid_argument", "mode and target must be strings")
        fixtures = self._targets(target)
        if not fixtures:
            raise ActionError("not_found", "No fixtures selected")
        if mode not in {"power", "brightness", "cct", "hsi", "rgb", "effect", "fan", "boost", "identify"}:
            raise ActionError("invalid_argument", "Unknown control mode")
        outputs = []
        if mode in {"power", "brightness", "cct", "hsi"}:
            from .transport import Transport
            # Validate the whole group before any backend is stopped, connected
            # or sent. This uses the same pure validators as Transport.control()
            # without constructing it (which would open the mesh state store).
            prepared, all_warnings = Transport.prepare_control(dict(args), fixtures)
            sdk_state = self.sdk.state if self.sdk else {}
            sdk_ready = bool(
                self.sdk
                and self.sdk.running
                and sdk_state.get("initialized") is True
            )
            if sdk_ready and mode in {"power", "brightness", "cct", "hsi"}:
                # Keep the running SDK connection instead of tearing it down and
                # reconnecting the native transport for every basic control.
                try:
                    if target.lower() in {"all", "*", ""}:
                        outputs.append(
                            await self._sdk_basic_output(
                                "all", prepared, all_warnings,
                                readback=prepared[0][1].readback,
                            )
                        )
                    else:
                        for fact, plan, warnings in prepared:
                            outputs.append(
                                await self._sdk_basic_output(
                                    fact.key, [(fact, plan, warnings)], warnings,
                                    readback=plan.readback,
                                )
                            )
                finally:
                    self._update_sdk_connection()
            else:
                if self.sdk:
                    await self.sdk.stop()
                    self.sdk = None
                if self.transport is None:
                    self.transport = Transport(self.store.mesh_config(), self.home)
                self.connection = {"state": "connected" if self.transport.connected else "connecting",
                                   "error": None, "backend": "native"}
                try:
                    # Transport validates completely before it opens Bluetooth.
                    if target.lower() in {"all", "*", ""}:
                        outputs.append(await self.transport.control(dict(args, target="all")))
                    else:
                        for fixture in fixtures:
                            values = dict(args, target=fixture.get("key", fixture["id"]))
                            outputs.append(await self.transport.control(values))
                finally:
                    self.connection = {"state": "connected" if self.transport.connected else "disconnected",
                                       "error": self.transport.connection_error, "backend": "native"}
        else:
            # Advanced fields use the exact SDK schema rather than guessing wire encodings.
            mapping = {"rgb": "sendRGBCommand", "fan": "setFanSpeed", "boost": "send_boost_cct_command",
                       "identify": "sendIAmHereCommand"}
            method = args.get("effect") if mode == "effect" else mapping.get(mode)
            if not isinstance(method, str):
                raise ActionError("invalid_argument", "Select a named effect or an SDK method")
            parameters = args.get("parameters", {})
            if not isinstance(parameters, dict):
                raise ActionError("invalid_argument", "parameters must be an object")
            plans = []
            for fixture in fixtures:
                if mode == "effect" and not method.startswith("send"):
                    from .effects import resolve_effect_commands
                    overrides = dict(parameters)
                    if "brightness" in args:
                        brightness = args["brightness"]
                        if isinstance(brightness, bool) or not isinstance(brightness, (int, float)) or not 0 <= brightness <= 100:
                            raise ActionError("invalid_argument", "Brightness must be 0..100 percent")
                        overrides["intensity"] = round(brightness * 10)
                    for source, destination in (("cct", "cct"), ("hue", "hue"), ("saturation", "saturation"), ("gm", "gm")):
                        if source in args:
                            overrides[destination] = args[source]
                    commands = resolve_effect_commands(method, fixture.get("capabilities"), fixture.get("state"), overrides)
                    for plan in commands:
                        plans.append((plan["method"], dict(plan["params"], address=fixture["address"])))
                else:
                    unused = set(args) - {"target", "mode", "effect", "parameters"}
                    if unused:
                        raise ActionError("invalid_argument", "Advanced SDK values belong in parameters: " + ", ".join(sorted(unused)))
                    plans.append((method, dict(parameters, address=fixture["address"])))
            # Resolve every fixture before sending anything, avoiding a half-applied group.
            for sdk_method, sdk_parameters in plans:
                output = await self._sdk_call(sdk_method, sdk_parameters)
                if output.get("accepted") is False:
                    raise ActionError("sdk_rejected", "The SDK rejected the lighting command")
                outputs.append(output)
        self.last_activity = time.monotonic()
        observed = []
        for output in outputs:
            for row in output.get("readback") or []:
                if isinstance(row, dict) and "id" in row:
                    self.store.update_fixture_state(row["id"], row.get("state"))
                    observed.append(row)
        self.revision += 1
        acknowledgements = [output.get("acknowledged") for output in outputs]
        return {"results": outputs, "readback": observed or None,
                "readback_attempted": any(output.get("readback_attempted", False) for output in outputs),
                "acknowledged": (all(acknowledgements) if all(value is not None for value in acknowledgements) else None)}

    async def _firmware(self, action: str, args: dict):
        if self.firmware is None:
            from .firmware import FirmwareService
            self.firmware = FirmwareService(self.store, self._sdk_call)
        if action == "firmware.check":
            return await self.firmware.check(args)
        if action == "firmware.download":
            return await self.firmware.download(args)
        return await self.firmware.prepare_update(args)

    def _queue_updates(self, plans: list[dict], *, verify_versions: bool = False):
        self._refresh_jobs()
        if self.job_tasks or any(j["state"] == "unconfirmed" for j in self.jobs.values()):
            raise ActionError("busy", "Verify the current firmware outcome before starting another update")
        if not plans:
            raise ActionError("nothing_to_update", "No firmware updates were selected")
        for plan in plans:
            if plan.get("method") not in {"firmwareUpdate", "updateOtaBle"} or not isinstance(plan.get("params"), dict):
                raise ActionError("invalid_plan", "Invalid firmware update plan")
            if plan["params"].get("confirm") is not True:
                raise ActionError("confirmation_required", "Firmware updates require confirm=true")
            if verify_versions and not all(plan.get(key) for key in ("fixture_id", "component", "version")):
                raise ActionError("invalid_plan", "Firmware plans require an expected version and fixture")
        ident = uuid.uuid4().hex
        job = {"id": ident, "method": plans[0]["method"] if len(plans) == 1 else "firmware.batch",
               "state": "queued", "started_at": datetime.now(timezone.utc).isoformat(),
               "steps": len(plans), "step": 0, "requires_version_verification": verify_versions,
               "result": {"steps": [], "completed": False, "success": None}, "error": None}
        self.jobs[ident] = job
        self.job_plans[ident] = plans

        async def execute_job():
            try:
                async with self.lock:
                    job["state"] = "running"
                    for index, plan in enumerate(plans):
                        if job.get("cancel_requested"):
                            job["state"] = "partial" if job["result"]["steps"] else "cancelled"
                            break
                        job.update(step=index + 1, current_method=plan["method"], fixture_id=plan.get("fixture_id"))
                        step = {"fixture_id": plan.get("fixture_id"), "component": plan.get("component"),
                                "expected_version": plan.get("version"), "response": None}
                        job["result"]["steps"].append(step)
                        response = await self._sdk_call(plan["method"], plan["params"],
                                                        cancel_if=lambda: job.get("cancel_requested", False))
                        step["response"] = response
                        if job.get("cancel_requested"):
                            if job.get("cancel_native_verified") or response.get("cancelled") is True:
                                transfer_started = (response.get("transfer_started")
                                                    if response.get("cancelled") is True
                                                    else self.sdk.progress.get("transfer_started"))
                                job["state"] = self._cancel_state(job, transfer_started)
                                job["cancel_native_verified"] = True
                                job["cancel"] = {
                                    "reason": response.get("cancel_reason") or self.sdk.progress.get("cancel_reason"),
                                    "native": response.get("native") or self.sdk.progress.get("native"),
                                }
                                job["progress"] = self.sdk.progress
                                job["error"] = None
                                break
                            if response.get("success") is True and response.get("completed") is True:
                                # A late original success cannot claim a cancelled
                                # job. Leave it for a fresh version readback.
                                job["state"] = "unconfirmed"
                                job["error"] = {"code": "late_success_after_cancel",
                                                "message": "A late firmware success arrived after cancellation; verify the firmware version"}
                                break
                        if response.get("accepted") is False or response.get("success") is False:
                            job["state"] = "failed"
                            break
                        if response.get("success") is not True or response.get("completed") is not True:
                            job["state"] = "unconfirmed"
                            break
                        if verify_versions:
                            self.firmware.invalidate(plan["fixture_id"])
                            verification = await self.firmware.verify_expected_version(
                                plan["fixture_id"], plan["component"], plan["version"])
                            step["verification"] = verification
                            if verification.get("verified") is not True:
                                job["state"] = "unconfirmed"
                                break
                    else:
                        job["state"] = "succeeded"
            except Exception as exc:
                # A transport/process error is not proof that the device did
                # not flash. Only an explicit SDK rejection is a known failure.
                if job.get("cancel_native_verified"):
                    pass  # keep the verified native cancellation
                elif getattr(exc, "code", None) == "cancelled_before_start":
                    job["result"]["steps"].pop()
                    job["state"] = "partial" if job["result"]["steps"] else "cancelled"
                else:
                    job["state"] = "unconfirmed"
                    job["error"] = error_response(None, exc)["error"]
            finally:
                job["result"].update(completed=job["state"] in {"succeeded", "failed", "partial", "cancelled"},
                                     success=True if job["state"] == "succeeded" else False if job["state"] in {"failed", "partial", "cancelled"} else None,
                                     unattempted=len(plans) - len(job["result"]["steps"]))
                self.revision += 1
                self.job_tasks.pop(ident, None)

        self.job_tasks[ident] = asyncio.create_task(execute_job())
        return {"job_id": ident, "state": "queued", "completed": False, "steps": len(plans)}

    async def _cancel_update(self, ident):
        if not isinstance(ident, str) or ident not in self.jobs:
            raise ActionError("not_found", "Firmware job not found")
        job = self.jobs[ident]
        if job["state"] not in {"queued", "running", "unconfirmed"}:
            return {"job_id": ident, "state": job["state"], "completed": True,
                    "cancel_requested": bool(job.get("cancel_requested"))}
        job["cancel_requested"] = True
        self.revision += 1
        response = None
        if self.sdk and self.sdk.progress.get("active") and not job.get("stop_requested"):
            method = job.get("current_method", job["method"])
            stop = {"firmwareUpdate": "firmwareUpdateStop", "updateOtaBle": "stopUpdateOtaBle"}.get(method)
            if stop is None or self.sdk.progress.get("method") != method:
                raise ActionError("operation_mismatch", "The active transfer does not match this job")
            # Cancellation must not wait for the device lock held by the job.
            # The original terminal callback still decides the current outcome.
            job["stop_requested"] = True
            response = await self.sdk.call(stop, {})
            if response.get("accepted") is False:
                job["stop_requested"] = False
        return {"job_id": ident, "state": job["state"], "cancel_requested": True,
                "completed": False, "stop_response": response}

    async def configure_openapi(self, enabled: bool):
        if enabled and self.openapi_server is None:
            from .openapi import serve
            try:
                self.openapi_server = await serve(self, host="127.0.0.1", port=33782)
                self.openapi_error = None
            except OSError:
                self.openapi_error = "Local compatibility port 33782 is unavailable"
                raise ActionError("port_unavailable", self.openapi_error) from None
        elif not enabled and self.openapi_server:
            server, self.openapi_server = self.openapi_server, None
            server.close()
            # The caller may itself be a WebSocket handler; never await its own closure.
            task = asyncio.create_task(server.wait_closed())
            self.openapi_closing.add(task)
            task.add_done_callback(self.openapi_closing.discard)
            self.openapi_error = None

    async def _apply(self, args: dict):
        kind, ident = args.get("kind"), args.get("id")
        if kind not in KINDS:
            raise ActionError("invalid_argument", "Unknown collection kind")
        item = next((i for i in self.store.snapshot().get(kind, []) if i["id"] == ident), None)
        if not item:
            raise ActionError("not_found", "Saved item not found")
        if kind == "presets":
            control = item.get("control")
            if not isinstance(control, dict):
                raise ActionError("unsupported_format", "This imported preset needs a control mapping")
            return await self._control(dict(control, target=args.get("target", "all")))
        controls = item.get("controls")
        if not isinstance(controls, list) or not controls:
            raise ActionError("invalid_argument", "This item has no saved lighting controls")
        outputs = []
        for control in controls:
            if not isinstance(control, dict):
                raise ActionError("invalid_argument", "Saved controls must be objects")
            outputs.append(await self._control(control))
        return {"results": outputs}

    async def dispatch(self, action: str, args: dict | None = None):
        args = {} if args is None else args
        if not isinstance(args, dict):
            raise ActionError("invalid_argument", "args must be an object")
        if action == "ping":
            return {"version": "0.2.0", "pid": os.getpid()}
        if action == "snapshot":
            return self.snapshot()
        if action == "app.activate":
            if sys.platform != "darwin":
                raise ActionError("unsupported_platform", "Window activation is available on macOS")
            process = await asyncio.create_subprocess_exec(
                "/usr/bin/open", "-b", "dev.vogel.glam", "--args", "--home", str(self.home),
                stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.DEVNULL,
            )
            try:
                code = await asyncio.wait_for(process.wait(), timeout=8)
            except asyncio.TimeoutError:
                raise ActionError("activation_unconfirmed", "macOS did not confirm the launch request") from None
            if code:
                raise ActionError("app_unavailable", "Open the installed Glam app once before using window activation")
            return {"requested": True, "completed": False}
        if action == "shutdown":
            if self.job_tasks or (self.sdk and self.sdk.progress.get("active")):
                raise ActionError("busy", "A device operation is still running; wait for its result before stopping")
            self.shutdown.set()
            return {"stopping": True}
        if action == "jobs.get":
            self._refresh_jobs()
            if args.get("id"):
                if args["id"] not in self.jobs:
                    raise ActionError("not_found", "Operation not found")
                return self.jobs[args["id"]]
            return list(self.jobs.values())
        if action == "jobs.wait":
            ident = args.get("id")
            seconds = args.get("timeout", 900)
            if not isinstance(ident, str) or ident not in self.jobs:
                raise ActionError("not_found", "Firmware job not found")
            if isinstance(seconds, bool) or not isinstance(seconds, (int, float)) or not 1 <= seconds <= 1800:
                raise ActionError("invalid_argument", "Wait timeout must be 1..1800 seconds")
            task = self.job_tasks.get(ident)
            if task is not None:
                try:
                    await asyncio.wait_for(asyncio.shield(task), timeout=seconds)
                except asyncio.TimeoutError:
                    self._refresh_jobs()
                    return dict(self.jobs[ident], wait_completed=False)
            self._refresh_jobs()
            return dict(self.jobs[ident], wait_completed=True)
        if action == "jobs.cancel":
            return await self._cancel_update(args.get("id"))
        if action == "sdk.status":
            return await self.sdk.snapshot() if self.sdk else {"running": False}
        if action == "sdk.call" and args.get("method") in {"firmwareUpdateStop", "stopUpdateOtaBle"}:
            expected = {"firmwareUpdateStop": "firmwareUpdate", "stopUpdateOtaBle": "updateOtaBle"}[args["method"]]
            for ident, job in self.jobs.items():
                if (job["state"] in {"queued", "running", "unconfirmed"}
                        and job.get("current_method", job["method"]) == expected):
                    return await self._cancel_update(ident)
            if self.sdk is None:
                raise ActionError("not_running", "There is no active SDK operation to stop")
            # A firmware job owns the device lock while awaiting its callback;
            # cancellation must remain reachable during that wait.
            return await self.sdk.call(args["method"], args.get("params", {}))
        blocked_during_update = {"connect", "disconnect", "scan", "status", "control", "sdk.call",
                                 "import_desktop", "collection.apply", "collection.put", "collection.delete", "jobs.verify"}
        if ((self.job_tasks or (self.sdk and self.sdk.progress.get("active")))
                and (action in blocked_during_update or action.startswith(("devices.", "network.", "firmware.")))):
            raise ActionError("busy", "A firmware operation is running; wait for its result or cancel it")
        if action == "sdk.call" and args.get("method") in {"firmwareUpdate", "updateOtaBle"}:
            return self._queue_updates([{"method": args["method"], "params": args.get("params", {})}])
        if action == "sdk.catalog":
            from .sdk_catalog import catalog
            result = catalog()
            return await result if inspect.isawaitable(result) else result
        if action == "effects.list":
            from .effects import supported_effect_types
            return [{"id": fixture["id"], "effects": list(supported_effect_types(fixture.get("capabilities")))}
                    for fixture in self._targets(args.get("target", "all"))]
        if action in {"firmware.check", "firmware.download", "firmware.prepare", "firmware.update"}:
            async with self.lock:
                if self.job_tasks:
                    raise ActionError("busy", "A firmware operation is already queued")
                result = await self._firmware(action, args)
                return self._queue_updates(result, verify_versions=True) if action == "firmware.update" else result
        if action == "jobs.verify":
            ident = args.get("id")
            if not isinstance(ident, str) or ident not in self.jobs:
                raise ActionError("not_found", "Firmware job not found")
            plans = self.job_plans.get(ident, [])
            if not plans or not all(p.get("fixture_id") and p.get("component") and p.get("version") for p in plans):
                raise ActionError("verification_unavailable", "This low-level job has no expected firmware versions")
            async with self.lock:
                if self.job_tasks:
                    raise ActionError("busy", "A firmware operation is queued or running")
                if self.firmware is None:
                    from .firmware import FirmwareService
                    self.firmware = FirmwareService(self.store, self._sdk_call)
                job = self.jobs[ident]
                attempted = len(job["result"]["steps"])
                if not attempted:
                    raise ActionError("nothing_to_verify", "No firmware steps were started for this job")
                checks = [await self.firmware.verify_expected_version(p["fixture_id"], p["component"], p["version"])
                          for p in plans[:attempted]]
                job["verification"] = checks
                if checks and all(c.get("verified") is True for c in checks):
                    job["state"] = "succeeded" if attempted == len(plans) else "partial"
                else:
                    job["state"] = "unconfirmed"
                job["result"].update(completed=job["state"] in {"succeeded", "partial"},
                                     success=True if job["state"] == "succeeded" else False if job["state"] == "partial" else None,
                                     unattempted=len(plans) - attempted)
                self.revision += 1
                return job
        if action.startswith("account.") or action.startswith("cloud."):
            if self.account is None:
                from .account import AccountManager
                self.account = AccountManager(self.home)
            return await self.account.dispatch(action, args)
        if action == "settings.set":
            values = args.get("values", {})
            if not isinstance(values, dict):
                raise ActionError("invalid_argument", "Settings values must be an object")
            if "theme" in values and (not isinstance(values["theme"], str) or values["theme"] not in {"system", "light", "dark"}):
                raise ActionError("invalid_argument", "Appearance must be system, light or dark")
            if "auto_connect" in values and not isinstance(values["auto_connect"], bool):
                raise ActionError("invalid_argument", "auto_connect must be a boolean")
            was_enabled = self.openapi_server is not None
            if "openapi_enabled" in values:
                if not isinstance(values["openapi_enabled"], bool):
                    raise ActionError("invalid_argument", "openapi_enabled must be a boolean")
                await self.configure_openapi(values["openapi_enabled"])
            try:
                result = self.store.set_settings(values)
            except Exception:
                await self.configure_openapi(was_enabled)
                raise
            self.revision += 1
            return result
        async with self.lock:
            if self.job_tasks:
                raise ActionError("busy", "A firmware operation is queued or running")
            if action.startswith("devices.") or action == "network.create":
                if self.devices is None:
                    from .devices import DeviceService
                    self.devices = DeviceService(self.store, self._sdk_call)
                reply = await self.devices.dispatch(action, args)
                if not reply.get("ok"):
                    error = reply.get("error", {})
                    raise ActionError(error.get("code", "device_error"), error.get("message", "Device operation failed"))
                result = reply["result"]
                if result.get("sdk_reload_required"):
                    await self._disconnect()
                if self.firmware:
                    self.firmware.invalidate()
                self.revision += 1
                return result
            if action == "connect":
                connection = await self._connect()
                await self._status("all")
                return connection
            if action == "disconnect":
                await self._disconnect()
                return dict(self.connection)
            if action == "scan":
                from .transport import Transport
                if self.sdk:
                    raise ActionError("busy", "Disconnect the SDK before scanning through the native backend")
                transport = self.transport or Transport(self.store.mesh_config(), self.home)
                return await transport.scan()
            if action == "status":
                return await self._status(args.get("target", "all"))
            if action == "control":
                return await self._control(args)
            if action == "import_desktop":
                await self._disconnect()
                result = self.store.import_desktop(Path(args["path"]) if args.get("path") else None)
                self.revision += 1
                return result
            if action == "collection.put":
                if args.get("kind") not in KINDS or not isinstance(args.get("item"), dict):
                    raise ActionError("invalid_argument", "A collection kind and item object are required")
                item = dict(args["item"])
                if "id" not in item:
                    import uuid
                    item["id"] = str(uuid.uuid4())
                result = self.store.put(args["kind"], item)
                self.revision += 1
                return result
            if action == "collection.delete":
                if args.get("kind") not in KINDS or not isinstance(args.get("id"), str):
                    raise ActionError("invalid_argument", "A collection kind and item id are required")
                self.store.delete(args["kind"], args["id"])
                self.revision += 1
                return {"deleted": True}
            if action == "collection.apply":
                return await self._apply(args)
            if action == "sdk.call":
                method, params = args.get("method"), args.get("params", {})
                if not isinstance(method, str) or not isinstance(params, dict):
                    raise ActionError("invalid_argument", "SDK method and parameter object are required")
                return await self._sdk_call(method, params)
            raise ActionError("unknown_action", f"Unknown action: {action[:80]}")

    async def close(self):
        await self.configure_openapi(False)
        if self.openapi_closing:
            await asyncio.gather(*list(self.openapi_closing), return_exceptions=True)
        # Firmware must not be silently cut off merely because a UI client disconnected.
        if self.job_tasks:
            await asyncio.gather(*list(self.job_tasks.values()), return_exceptions=True)
        async with self.lock:
            try:
                await self._disconnect()
            finally:
                self.store.close()

    async def monitor(self):
        """Refresh observed state while connected, yielding to user operations."""
        while not self.shutdown.is_set():
            await asyncio.sleep(5)
            connected = bool((self.transport and self.transport.connected)
                             or (self.sdk and self.sdk.running and self.sdk.state.get("connected")))
            if (time.monotonic() - self.last_activity > 30 or self.lock.locked()
                    or self.job_tasks or not connected):
                continue
            async with self.lock:
                if self.sdk and self.sdk.progress.get("active"):
                    continue
                try:
                    await self._status("all")
                except Exception as exc:
                    log.warning("Status refresh failed: %s", type(exc).__name__)


def error_response(ident, exc: Exception) -> dict:
    if isinstance(exc, (ValueError, FileNotFoundError)):
        code = getattr(exc, "code", "invalid_argument")
        message = str(exc)
    elif isinstance(exc, TimeoutError):
        code, message = "timeout", "The operation did not complete before its deadline"
    else:
        # Adapter failures may include private config in a repr; never forward it wholesale.
        code, message = "operation_failed", "The operation failed; check Bluetooth permissions and connection status"
        log.warning("Operation failed: %s", type(exc).__name__)
    error = {"code": code, "message": message}
    partial = getattr(exc, "partial", None)
    if isinstance(partial, dict) and partial:
        error["partial"] = partial
    return {"id": ident, "ok": False, "error": error}


async def run(home: Path):
    home.mkdir(parents=True, exist_ok=True, mode=0o700)
    home.chmod(0o700)
    lock_fd = os.open(home / "engine.lock", os.O_RDWR | os.O_CREAT, 0o600)
    try:
        fcntl.flock(lock_fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        os.close(lock_fd)
        return
    socket_path = home / "control.sock"
    engine = None
    server = None
    monitor = None
    startup = None
    clients = set()
    try:
        socket_path.unlink(missing_ok=True)
        engine = Engine(home)

        async def client(reader, writer):
            task = asyncio.current_task()
            clients.add(task)
            try:
                while not engine.shutdown.is_set():
                    ident = None
                    try:
                        raw = await asyncio.wait_for(reader.readline(), timeout=60)
                        if not raw:
                            break
                        if len(raw) > MAX_FRAME:
                            raise ActionError("frame_too_large", "Request exceeds 1 MiB")
                        req = json.loads(raw)
                        if not isinstance(req, dict) or not isinstance(req.get("action"), str):
                            raise ActionError("invalid_request", "Expected a request object with an action")
                        ident = req.get("id")
                        deadline = 1805 if req["action"] == "jobs.wait" else 120
                        result = await asyncio.wait_for(engine.dispatch(req["action"], req.get("args")), timeout=deadline)
                        response = {"id": ident, "ok": True, "result": result}
                    except Exception as exc:
                        response = error_response(ident, exc)
                    encoded = json.dumps(response, allow_nan=False).encode() + b"\n"
                    if len(encoded) > MAX_FRAME:
                        encoded = json.dumps(error_response(ident, ActionError("response_too_large", "Response exceeds 1 MiB"))).encode() + b"\n"
                    writer.write(encoded)
                    await writer.drain()
            except (BrokenPipeError, ConnectionError):
                pass
            finally:
                clients.discard(task)
                writer.close()
                with contextlib.suppress(ConnectionError):
                    await writer.wait_closed()

        server = await asyncio.start_unix_server(client, str(socket_path), limit=MAX_FRAME + 1)
        socket_path.chmod(0o600)
        monitor = asyncio.create_task(engine.monitor())
        if engine.store.snapshot().get("settings", {}).get("auto_connect", False):
            async def auto_connect():
                try:
                    await engine.dispatch("connect")
                except Exception as exc:
                    log.warning("Startup connection failed: %s", type(exc).__name__)
            startup = asyncio.create_task(auto_connect())
        if engine.store.snapshot().get("settings", {}).get("openapi_enabled", False):
            try:
                await engine.configure_openapi(True)
            except ActionError:
                log.warning("Compatibility API could not start; local control remains available")
        loop = asyncio.get_running_loop()
        for sig in (signal.SIGINT, signal.SIGTERM):
            loop.add_signal_handler(sig, engine.shutdown.set)
        await engine.shutdown.wait()
    finally:
        if startup:
            startup.cancel()
            await asyncio.gather(startup, return_exceptions=True)
        if monitor:
            monitor.cancel()
            await asyncio.gather(monitor, return_exceptions=True)
        if server:
            server.close()
            await server.wait_closed()
        # Let a shutdown request deliver its reply before cancelling idle clients.
        if clients:
            done, pending = await asyncio.wait(clients, timeout=0.25)
            for task in pending:
                task.cancel()
            await asyncio.gather(*pending, return_exceptions=True)
        if engine:
            await engine.close()
        socket_path.unlink(missing_ok=True)
        os.close(lock_fd)


def main():
    import argparse
    parser = argparse.ArgumentParser(description="Glam background engine")
    parser.add_argument("--home", type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    logging.basicConfig(level=logging.WARNING, format="%(levelname)s %(name)s: %(message)s")
    asyncio.run(run(args.home or app_home()))


if __name__ == "__main__":
    main()
