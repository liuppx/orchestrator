from __future__ import annotations

import json
import os
from datetime import UTC, datetime, timedelta
from pathlib import Path
from unittest.mock import patch
from uuid import uuid4

from eth_account import Account
from sqlalchemy import select

from orchestrator.hub_client import HubClient, HubClientConfig, HttpHubTransport
from orchestrator.hub_client.operations import OperationsAdapter
from orchestrator.storage import AuditEvent, MachineHub, MachineHubCommand, sessions_for
from test_public_auth_api import PublicApiHarness


class MachineOperationsTest(PublicApiHarness):
    def setUp(self):
        super().setUp()
        self.owner = Account.create()
        env = patch.dict(os.environ, {
            "HUB_SESSION_SECRET": uuid4().hex,
            "HUB_MACHINE_OPERATORS": json.dumps({"pilot": [self.owner.address.lower()]}),
        })
        env.start()
        self.addCleanup(env.stop)
        self.start_server("never", use_database=True)
        self.root = Path(self.tmpdir.name)
        self.headers = self.login(self.owner)
        self.now = datetime.now(UTC)
        self.service = self.root / "demo-service-v1.2.3"
        scripts = self.service / "scripts"
        scripts.mkdir(parents=True)
        (self.root / "demo").symlink_to(self.service)
        (scripts / "starter.sh").write_text('echo "$1" >> actions\n')
        (scripts / "health-check.sh").write_text('test "$*" = "--level all" && test ! -f unhealthy\n')
        (self.root / "deploy.sh").write_text(
            'set -eu\nmv demo-service-v1.2.3 "demo-service-$1"\nln -sfn "demo-service-$1" demo\necho deploy >> demo/actions\n'
        )
        (self.root / "job.sh").write_text(
            'echo sensitive-output\ntest -z "$HUB_ADMIN_TOKEN" || exit 9\necho run >> runs\n'
        )
        self.manifest = self.root / "operations.toml"
        self.manifest.write_text(f"""
[[services]]
id = "demo"
name = "演示服务"
directory = "{self.root}/demo"
actions = ["start", "stop"]
health_check = true
deploy_script = "{self.root}/deploy.sh"
deploy_version = "v1.2.4"

[[tasks]]
id = "job"
name = "巡检任务"
script = "{self.root}/job.sh"
schedule = {{ kind = "interval", seconds = 60 }}
""")
        status, issued, _ = self.request("/api/v1/internal/hubs/pilot/credentials", "POST", {},
                                         {"Authorization": "Bearer test-admin-token"})
        self.assertEqual(status, 200)
        self.transport = HttpHubTransport(self.base, "pilot", issued["token"])
        self.state = self.root / "hub.sqlite3"
        self.client = self.make_client()
        self.client.run_once()
        self.workloads = {item["workload_type"]: item["instance_id"] for item in self.machine()["workloads"]}

    def make_client(self):
        client = HubClient(HubClientConfig.local("pilot", "1.0", self.state), self.transport,
                           [OperationsAdapter(self.manifest, self.state)], clock=lambda: self.now)
        self.addCleanup(client.close)
        return client

    def machine(self):
        status, body, _ = self.request("/api/v1/public/machines", headers=self.headers)
        self.assertEqual(status, 200, body)
        return body[0]

    def history(self):
        status, body, _ = self.request("/api/v1/public/machines/pilot/activity", headers=self.headers)
        self.assertEqual(status, 200, body)
        return body

    def issue(self, action, kind="service", status=202, headers=None, **extra):
        payload = {"target_instance_id": self.workloads[kind], "operation": action,
                   "request_id": str(uuid4()), **extra}
        actual, response, _ = self.request("/api/v1/public/machines/pilot/commands", "POST", payload,
                                            headers or self.headers)
        self.assertEqual(actual, status, response)
        return response

    def test_authorization_inventory_and_expiry(self):
        other = self.login(Account.create())
        self.assertEqual(self.request("/api/v1/public/machines", headers=other)[1], [])
        self.assertEqual(self.request("/api/v1/public/machines/pilot/activity", headers=other)[0], 404)
        self.issue("start_instance", status=404, headers=other)
        self.assertNotIn("pilot", str(self.request("/api/v1/public/runtime/providers", headers=other)[1]))
        self.assertEqual(self.request("/api/v1/public/runtime/hubs", headers=self.headers)[1]["total"], 1)
        self.assertEqual(self.request("/api/v1/public/runtime/hubs", headers=other)[1]["total"], 0)
        self.assertNotIn(str(self.root), str(self.machine()))
        self.assertEqual(self.machine()["workloads"][0]["runtime_version"], "v1.2.3")
        self.issue("restart_instance", status=409)
        self.issue("start_instance", status=422, script="forbidden")
        with sessions_for(self.settings.database_url).begin() as session:
            session.get(MachineHub, "pilot").last_seen_at = self.now - timedelta(minutes=2)
        self.assertEqual(self.machine()["status"], "offline")
        self.issue("start_instance", status=409)
        self.assertEqual(self.history(), [])

    def test_service_deployment_idempotency_health_and_audit(self):
        key = str(uuid4())
        receipt = self.issue("deploy_instance", request_id=key)
        self.assertEqual(self.issue("deploy_instance", request_id=key), receipt)
        self.issue("start_instance", status=409, request_id=key)
        self.issue("stop_instance", status=409)
        self.client.run_once()
        self.assertEqual(self.history()[0]["status"], "succeeded")
        self.service = self.root / "demo-service-v1.2.4"
        self.assertEqual(self.machine()["workloads"][0]["runtime_version"], "v1.2.4")
        self.assertNotIn("deploy_instance", self.machine()["workloads"][0]["capabilities"])
        self.assertEqual(self.issue("deploy_instance", request_id=key)["command_id"], receipt["command_id"])
        for action in ("start", "stop"):
            self.issue(action + "_instance")
            self.client.run_once()
        self.assertEqual((self.service / "actions").read_text().splitlines(), ["deploy", "start", "stop"])
        (self.service / "unhealthy").touch()
        self.issue("inspect_instance")
        self.client.run_once()
        self.assertEqual(self.history()[0]["error_code"], "HEALTH_CHECK_FAILED")
        with sessions_for(self.settings.database_url)() as session:
            audit = session.scalars(select(AuditEvent).where(AuditEvent.action == "hub.command.issue")).all()
            self.assertEqual(len(audit), 4)
            self.assertEqual(audit[0].actor.lower(), self.owner.address.lower())

    def test_manual_and_scheduled_runs_pause_and_persist(self):
        self.now += timedelta(seconds=2)
        self.issue("run_instance_once", "task")
        self.client.run_once()
        self.assertEqual(self.history()[0]["exit_code"], 0)
        self.assertNotIn("sensitive-output", str(self.history()))
        self.issue("start_instance", "task")
        self.client.run_once()
        self.client.close()
        self.client = self.make_client()
        self.now += timedelta(seconds=65)
        self.assertEqual(self.client.run_once().executed_runs, 1)
        self.assertEqual(self.client.run_once().executed_runs, 0)
        self.assertEqual(self.history()[0]["operation"], "schedule")
        self.issue("stop_instance", "task")
        self.client.run_once()
        self.now += timedelta(minutes=3)
        self.assertEqual(self.client.run_once().executed_runs, 0)
        self.assertEqual((self.root / "runs").read_text().splitlines(), ["run", "run"])
        (self.root / "job.sh").write_text("exit 7\n")
        receipt = self.issue("run_instance_once", "task")
        self.client.run_once()
        result = next(x for x in self.history() if x["id"] == receipt["command_id"])
        self.assertEqual((result["status"], result["exit_code"]), ("failed", 7))

    def test_pending_deployment_does_not_start_after_reconnect(self):
        receipt = self.issue("deploy_instance")
        with sessions_for(self.settings.database_url).begin() as session:
            session.get(MachineHubCommand, str(receipt["command_id"])).issued_at = self.now - timedelta(minutes=2)
        self.client.run_once()
        self.assertEqual(self.history()[0]["status"], "expired")
        self.assertFalse((self.service / "actions").exists())

    def test_script_success_without_the_expected_release_is_a_failure(self):
        (self.root / "deploy.sh").write_text("exit 0\n")
        self.issue("deploy_instance")
        self.client.run_once()
        self.assertEqual(self.history()[0]["error_code"], "DEPLOY_VERSION_MISMATCH")

    def test_deployment_is_not_advertised_without_a_local_health_check(self):
        (self.service / "scripts/health-check.sh").unlink()
        adapter = OperationsAdapter(self.manifest, self.state)
        service = next(item for item in adapter.discover() if item.workload_type == "service")
        self.assertNotIn("deploy_instance", service.capabilities)

    def test_invalid_manifest_and_stale_command(self):
        original = self.manifest.read_text()
        for invalid in (original.replace('id = "job"', 'id = "demo"'),
                        original.replace("seconds = 60", "seconds = 1"),
                        original.replace('actions = ["start", "stop"]', 'actions = ["shell"]')):
            self.manifest.write_text(invalid)
            with self.assertRaises(ValueError):
                OperationsAdapter(self.manifest, self.state)
        self.issue("deploy_instance")
        self.client.close()
        self.manifest.write_text(original.replace("演示服务", "新清单"))
        self.client = self.make_client()
        self.client.run_once()
        self.assertEqual(self.history()[0]["status"], "rejected")
        self.assertFalse((self.service / "actions").exists())
