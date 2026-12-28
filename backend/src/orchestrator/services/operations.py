"""Wallet-scoped machine inventory and operation history, independent of the agent catalog."""
from __future__ import annotations

from datetime import UTC, datetime, timedelta
from typing import Literal
from uuid import UUID, uuid4

from pydantic import BaseModel, ConfigDict
from sqlalchemy import select

from orchestrator.config import Settings
from orchestrator.protocols.hub_v1 import (
    OPERATIONS_RUNTIME,
    HubCommandIssueRequestV1,
    HubCommandOperation,
    HubInstanceScheduleV1,
    HubRunOncePayloadV1,
    InstanceId,
)
from orchestrator.services.hubs import _utc
from orchestrator.storage import MachineHub, MachineHubCommand, MachineHubEvent, sessions_for


def managed_machines(settings: Settings, wallet: str) -> tuple[str, ...]:
    if not settings.session_secret.strip() or settings.session_secret == "change-me-control-plane-session-secret":
        return ()
    return tuple(key for key, addresses in settings.machine_operators.items()
                 if wallet.lower() in {address.lower() for address in addresses})


class MachineAction(BaseModel):
    model_config = ConfigDict(extra="forbid")
    target_instance_id: InstanceId
    operation: Literal["inspect_instance", "deploy_instance", "start_instance", "stop_instance",
                       "restart_instance", "run_instance_once"]
    request_id: UUID

    def command(self, wallet: str, revision: int) -> HubCommandIssueRequestV1:
        now = datetime.now(UTC)
        payload = None
        if self.operation == "run_instance_once":
            payload = HubRunOncePayloadV1(kind="run_once", run_id=uuid4(), trigger="manual", scheduled_for=now)
        return HubCommandIssueRequestV1(
            target_instance_id=self.target_instance_id, runtime_type=OPERATIONS_RUNTIME,
            operation=HubCommandOperation(self.operation), desired_revision=revision, operation_payload=payload,
            trace_id=f"machine-{self.request_id}", idempotency_key=f"ops:{wallet.lower()}:{self.request_id}",
            expires_at=now + timedelta(minutes=20),
        )


class MachineWorkload(BaseModel):
    instance_id: str
    display_name: str
    workload_type: Literal["service", "task"]
    runtime_version: str | None = None
    deploy_version: str | None = None
    port: int | None = None
    observed_state: str
    observed_at: datetime
    capabilities: list[str]
    schedule: HubInstanceScheduleV1 | None = None


class MachineView(BaseModel):
    id: str
    status: str
    hostname: str | None
    operating_system: str | None
    architecture: str | None
    hub_version: str | None
    cpu_count: int | None
    last_seen_at: datetime | None
    operations_enabled: bool
    workloads: list[MachineWorkload]


class Activity(BaseModel):
    id: str
    instance_id: str
    operation: str
    status: str
    at: datetime
    error_code: str | None = None
    exit_code: int | None = None


def machines(settings: Settings, wallet: str) -> list[MachineView]:
    ids = managed_machines(settings, wallet)
    if not ids:
        return []
    cutoff = datetime.now(UTC) - timedelta(seconds=settings.runtime_node_offline_after_seconds)
    with sessions_for(settings.database_url)() as session:
        rows = session.scalars(select(MachineHub).where(MachineHub.id.in_(ids)).order_by(MachineHub.id))
        result = []
        for hub in rows:
            metadata = hub.metadata_json or {}
            cpu = metadata.get("resources", {}).get("cpu_count")
            seen = _utc(hub.last_seen_at) if hub.last_seen_at else None
            status = "online" if hub.status == "online" and seen and seen >= cutoff else "offline" if seen else "pending"
            enabled = any(a["runtime_type"] == OPERATIONS_RUNTIME for a in metadata.get("adapters", []))
            result.append(MachineView(
                id=hub.id, status=status, last_seen_at=seen, hostname=metadata.get("hostname"),
                hub_version=metadata.get("hub_version"), operating_system=metadata.get("operating_system"),
                architecture=metadata.get("architecture"), cpu_count=cpu if type(cpu) is int else None,
                operations_enabled=enabled,
                workloads=[
                    MachineWorkload.model_validate({**item, "display_name": item.get("display_name") or item["instance_id"]})
                    for item in (hub.inventory_json or {}).get("instances", [])
                    if enabled and item["runtime_type"] == OPERATIONS_RUNTIME
                    and item.get("workload_type") in {"service", "task"}
                ],
            ))
        return result


def machine_activity(settings: Settings, hub_id: str) -> list[Activity]:
    now = datetime.now(UTC)
    with sessions_for(settings.database_url)() as session:
        commands = session.scalars(select(MachineHubCommand).where(
            MachineHubCommand.hub_id == hub_id, MachineHubCommand.runtime_type == OPERATIONS_RUNTIME,
        ).order_by(MachineHubCommand.created_at.desc()).limit(30))
        activity = []
        for command in commands:
            outcome = command.result_json or {}
            status = command.status
            if status in ("pending", "running") and _utc(command.expires_at) <= now:
                status = "expired"
            activity.append(Activity(
                id=command.id, instance_id=command.target_instance_id, operation=command.operation,
                status=status, at=_utc(command.issued_at), error_code=outcome.get("error_code"),
                exit_code=(outcome.get("result") or {}).get("exit_code"),
            ))
        # Scheduled runs have no command. Use the newest durable transition per run.
        transitions = session.scalars(select(MachineHubEvent.payload).where(
            MachineHubEvent.hub_id == hub_id, MachineHubEvent.event_type == "scheduled_run",
        ).order_by(MachineHubEvent.sequence.desc()).limit(96))
        seen = set()
        for event in transitions:
            if (event["runtime_type"] != OPERATIONS_RUNTIME or event["trigger"] != "schedule"
                    or event["run_id"] in seen):
                continue
            seen.add(event["run_id"])
            activity.append(Activity(
                id=event["run_id"], instance_id=event["instance_id"], operation="schedule",
                status=event["state"], at=event["started_at"] or event["scheduled_for"],
                error_code=event.get("error_code"), exit_code=event.get("exit_code"),
            ))
        return sorted(activity, key=lambda item: item.at, reverse=True)[:30]
