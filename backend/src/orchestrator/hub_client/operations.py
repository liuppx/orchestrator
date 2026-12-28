"""Local, explicitly provisioned YeYing services and shell tasks.

The inventory contains identifiers and capabilities only. Script paths, arguments
and process output never cross the Hub boundary.
"""
from __future__ import annotations

import hashlib
import os
import re
import signal
import socket
import stat
import subprocess
import time
import tomllib
from datetime import UTC, datetime
from pathlib import Path
from typing import Literal

from pydantic import BaseModel, ConfigDict, Field, FilePath, model_validator

from orchestrator.models.schemas import InstanceSchedule
from orchestrator.protocols.hub_v1 import (
    OPERATIONS_RUNTIME,
    DeploymentMode,
    HubCommandOperation as Op,
    HubCommandV1,
    HubInstanceScheduleV1,
    HubRunOncePayloadV1,
    HubRunOnceResultV1,
    HubRuntimeAdapterV1,
    HubRuntimeInstanceV1,
    RuntimeObservedState as State,
)

from .core import AdapterExecution, AdapterExecutionContext, AdapterExecutionUncertain


class _Workload(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str = Field(pattern=r"^[a-z][a-z0-9_-]{0,47}$")
    name: str = Field(min_length=1, max_length=128)
    timeout_seconds: int = Field(default=300, ge=1, le=900)

    @property
    def instance_id(self) -> str:
        # Changing a definition invalidates stale commands and previously enabled schedules.
        digest = hashlib.sha256(self.model_dump_json().encode()).hexdigest()[:16]
        return f"ops.{self.id}.{digest}"


class _Service(_Workload):
    directory: Path
    port: int | None = Field(default=None, ge=1, le=65535)
    actions: list[Literal["start", "stop", "restart"]] = Field(default_factory=list)
    health_check: bool = False
    deploy_script: FilePath | None = None
    deploy_version: str | None = Field(default=None, pattern=r"^v[0-9][a-zA-Z0-9.+_-]{0,126}$")

    @property
    def starter(self) -> Path:
        return self.directory / "scripts/starter.sh"

    @property
    def health(self) -> Path:
        return self.directory / "scripts/health-check.sh"

    @model_validator(mode="after")
    def check_paths(self) -> "_Service":
        if not self.directory.is_absolute() or (self.deploy_script and not self.deploy_script.is_absolute()):
            raise ValueError("service paths must be absolute")
        if len(set(self.actions)) != len(self.actions):
            raise ValueError("duplicate starter action")
        for path in (self.starter, self.health if self.health_check else None, self.deploy_script):
            if path is not None and path.is_file() and path.stat().st_mode & (stat.S_IWGRP | stat.S_IWOTH):
                raise ValueError(f"service script is group/world writable: {path.name}")
        if bool(self.deploy_script) != bool(self.deploy_version) or (self.deploy_script and not self.health_check):
            raise ValueError("deployment requires deploy_script, deploy_version and health_check=true")
        if not self.deploy_script:
            if not self.directory.is_dir():
                raise ValueError("service directory is missing and no deployment script is configured")
            if self.actions and not self.starter.is_file():
                raise ValueError("scripts/starter.sh is missing")
            if self.health_check and not self.health.is_file():
                raise ValueError("scripts/health-check.sh is missing")
        return self

    def state(self) -> State:
        if not self.directory.is_dir():
            return State.NOT_INSTALLED
        if (self.directory / ".first-install-pending").exists():
            return State.DEGRADED
        if not self.port:
            return State.UNKNOWN
        try:
            with socket.create_connection(("127.0.0.1", self.port), timeout=0.25):
                return State.RUNNING
        except OSError:
            return State.STOPPED

    def capabilities(self) -> list[str]:
        actions = [f"{action}_instance" for action in self.actions] if self.starter.is_file() else []
        if self.health_check and self.health.is_file():
            actions.append(Op.INSPECT_INSTANCE.value)
        if (self.deploy_script and self.deploy_script.is_file() and self.health_check
                and self.health.is_file() and self.version() != self.deploy_version):
            actions.append(Op.DEPLOY_INSTANCE.value)
        return actions

    def version(self) -> str | None:
        try:
            match = re.search(r"-service-(v[0-9][a-zA-Z0-9.+_-]{0,126})$", self.directory.resolve().name)
        except (OSError, RuntimeError):
            return None
        return match[1] if match else None


class _Task(_Workload):
    script: FilePath
    schedule: InstanceSchedule | None = None

    @model_validator(mode="after")
    def check_task(self) -> "_Task":
        if not self.script.is_absolute():
            raise ValueError("task script must be absolute")
        if self.script.stat().st_mode & (stat.S_IWGRP | stat.S_IWOTH):
            raise ValueError("task script must not be group/world writable")
        if self.schedule and self.schedule.expr and len(self.schedule.expr.split()) != 5:
            raise ValueError("use a five-field cron schedule")
        return self


class _Manifest(BaseModel):
    model_config = ConfigDict(extra="forbid")
    services: list[_Service] = Field(default_factory=list, max_length=128)
    tasks: list[_Task] = Field(default_factory=list, max_length=128)


def _run(script: Path, args: list[str], cwd: Path, context: AdapterExecutionContext, timeout: int) -> int:
    context.raise_if_cancelled()
    # Exclude Hub/Backend tokens and shell startup overrides. Each module loads its own config.
    env = {k: os.environ[k] for k in ("HOME", "USER", "LANG", "TZ", "PATH") if k in os.environ}
    with subprocess.Popen(
        ["/bin/bash", str(script), *args], cwd=cwd, env=env, start_new_session=True,
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    ) as process:
        deadline = time.monotonic() + timeout
        while process.poll() is None:
            if time.monotonic() >= deadline or context.wait_for_cancellation(0.1):
                try:
                    os.killpg(process.pid, signal.SIGTERM)
                    time.sleep(0.3)
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                context.raise_if_cancelled()
                raise AdapterExecutionUncertain("SCRIPT_TIMEOUT")
        return process.returncode


class OperationsAdapter:
    def __init__(self, manifest: Path, state_path: Path):
        if (not manifest.is_absolute() or not manifest.is_file()
                or manifest.stat().st_mode & (stat.S_IWGRP | stat.S_IWOTH)
                or manifest.parent.stat().st_mode & (stat.S_IWGRP | stat.S_IWOTH)):
            raise ValueError("use an absolute manifest path, writable only by its owner")
        config = _Manifest.model_validate(tomllib.loads(manifest.read_text(encoding="utf-8")))
        items = [*config.services, *config.tasks]
        if len({item.id for item in items}) != len(items):
            raise ValueError("operations IDs must be unique on this machine")
        self.items = {item.instance_id: item for item in items}
        self.state_dir = state_path.with_name(state_path.name + ".schedules")

    def descriptor(self) -> HubRuntimeAdapterV1:
        return HubRuntimeAdapterV1(
            runtime_type=OPERATIONS_RUNTIME, adapter_version="1.0",
            capabilities=[Op.INSPECT_INSTANCE, Op.START_INSTANCE, Op.STOP_INSTANCE,
                          Op.RESTART_INSTANCE, Op.DEPLOY_INSTANCE, Op.RUN_INSTANCE_ONCE],
        )

    def schedule_enabled_since(self, instance_id: str) -> datetime | None:
        if instance_id not in self.items:
            return None
        try:
            return datetime.fromisoformat((self.state_dir / instance_id).read_text(encoding="ascii"))
        except (OSError, ValueError):
            return None

    def schedule_enabled(self, instance_id: str) -> bool:
        return self.schedule_enabled_since(instance_id) is not None

    def _describe(self, item: _Task | _Service) -> HubRuntimeInstanceV1:
        common = dict(instance_id=item.instance_id, display_name=item.name, runtime_type=OPERATIONS_RUNTIME,
                      observed_at=datetime.now(UTC))
        if isinstance(item, _Service):
            return HubRuntimeInstanceV1(
                **common, workload_type="service", deployment_mode=DeploymentMode.SERVICE, port=item.port,
                capabilities=item.capabilities(), observed_state=item.state(), runtime_version=item.version(),
                deploy_version=item.deploy_version,
            )
        enabled = self.schedule_enabled(item.instance_id)
        capabilities = [Op.RUN_INSTANCE_ONCE] if item.script.is_file() else []
        if item.schedule:
            if enabled:
                capabilities.append(Op.STOP_INSTANCE)
            elif item.script.is_file():
                capabilities.append(Op.START_INSTANCE)
        state = State.RUNNING if enabled else State.STOPPED
        return HubRuntimeInstanceV1(
            **common, workload_type="task", capabilities=capabilities,
            deployment_mode=DeploymentMode.SCHEDULED if item.schedule else None,
            schedule=HubInstanceScheduleV1(**item.schedule.model_dump()) if item.schedule else None,
            observed_state=state if item.script.is_file() else State.NOT_INSTALLED,
        )

    def discover(self) -> list[HubRuntimeInstanceV1]:
        return [self._describe(item) for item in self.items.values()]

    def execute(self, command: HubCommandV1, context: AdapterExecutionContext) -> AdapterExecution:
        item = self.items.get(command.target_instance_id)
        if not item or command.operation not in self._describe(item).capabilities:
            return AdapterExecution(False, State.UNKNOWN, "NOT_ALLOWED")
        context.raise_if_cancelled()
        try:
            if isinstance(item, _Service):
                return self._service(item, command.operation, context)
            if command.operation == Op.RUN_INSTANCE_ONCE:
                payload = command.operation_payload
                assert isinstance(payload, HubRunOncePayloadV1)
                started = datetime.now(UTC)
                code = _run(item.script, [], item.script.parent, context, min(item.timeout_seconds, payload.timeout_seconds))
                result = HubRunOnceResultV1(
                    kind="instance_run", run_id=payload.run_id, state="succeeded" if code == 0 else "failed",
                    exit_code=code, started_at=started, finished_at=datetime.now(UTC),
                )
                return AdapterExecution(code == 0, self._describe(item).observed_state,
                                        None if code == 0 else "TASK_FAILED", result=result)
            marker = self.state_dir / item.instance_id
            if command.operation == Op.START_INSTANCE:
                self.state_dir.mkdir(mode=0o700, exist_ok=True, parents=True)
                temporary = marker.with_suffix(".tmp")
                temporary.write_text(datetime.now(UTC).isoformat(), encoding="ascii")
                temporary.replace(marker)
            else:
                marker.unlink(missing_ok=True)
            return AdapterExecution(True, self._describe(item).observed_state)
        except OSError:
            return AdapterExecution(False, State.ERROR, "LOCAL_IO_ERROR")

    def _service(self, item: _Service, operation: Op, context: AdapterExecutionContext) -> AdapterExecution:
        if operation == Op.DEPLOY_INSTANCE:
            script = item.deploy_script
            assert script is not None and item.deploy_version is not None
            if _run(script, [item.deploy_version], script.parent, context, item.timeout_seconds):
                return AdapterExecution(False, item.state(), "DEPLOY_FAILED")
            if not item.directory.is_dir() or (item.directory / ".first-install-pending").exists():
                return AdapterExecution(False, item.state(), "INSTALL_INCOMPLETE")
            if item.version() != item.deploy_version:
                return AdapterExecution(False, item.state(), "DEPLOY_VERSION_MISMATCH")
        elif operation != Op.INSPECT_INSTANCE:
            action = operation.value.removesuffix("_instance")
            if _run(item.starter, [action], item.directory, context, item.timeout_seconds):
                return AdapterExecution(False, item.state(), "STARTER_FAILED")
        if item.health_check and operation != Op.STOP_INSTANCE:
            if not item.health.is_file() or _run(item.health, ["--level", "all"], item.directory, context, 60):
                return AdapterExecution(False, State.DEGRADED, "HEALTH_CHECK_FAILED")
        state = item.state()
        if item.port and state != (State.STOPPED if operation == Op.STOP_INSTANCE else State.RUNNING):
            return AdapterExecution(False, state, "PORT_STATE_MISMATCH")
        return AdapterExecution(True, state)

    def recover(self, command: HubCommandV1, context: AdapterExecutionContext) -> None:
        # In particular never retry a deployment after an ambiguous interruption.
        return None
