"""Reconcile a frozen Process activity through the actual runner HTTPS handler.

The test substitutes the daemon boundary only. It never uses the host Docker
socket or claims to qualify runsc. The guest bootstrap sees two fixed scripts.
"""

import asyncio
from contextlib import contextmanager
from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone
from hashlib import sha256
from http.server import ThreadingHTTPServer
import importlib.util
from ipaddress import ip_address
import json
from pathlib import Path
import sqlite3
import ssl
import subprocess
import sys
from threading import Event, Lock, Thread
import time
from uuid import UUID, uuid4, uuid5

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import NameOID
import pytest

from app.agent import Agent, Title
from app.process.bpmn import Flow, Node, Workflow, compile_bpmn, to_bpmn
from app.process.models import ProcessNodeAttempt, ProcessNodeRun, ProcessRun, ProcessStartJob, ProcessVariableChange
from app.process.native_definitions import create as create_definition
from app.process.values import Variable
from core.database import get_db_session
from core.database.native import run_postgres_command
from core.native_runtime import runtime_binary
from core.settings import settings
from core.user import UserModel
from tests.native_storage import native_storage_mounts as native_storage_mounts

COMPUTE = 'output = {"total": {"type": "int", "value": input["amount"]["value"] * 2}}'
WAIT = "import time\ntime.sleep(12)"
UNDECLARED = 'output = {"unapproved": {"type": "int", "value": 7}}'
TOKEN = "fixture-process-python-https-only-local-credential"
SECRET_DIAGNOSTIC = "private runner diagnostic must never be copied"
RUNNER = Path(__file__).resolve().parents[4] / "process-runner"


def _released() -> Event:
    event = Event()
    event.set()
    return event


@dataclass
class BrokerWitness:
    """Only these fixed test scripts get a dialog with the real runner job."""

    scripts: tuple[str, ...]
    call_ready: Event = field(default_factory=Event)
    expose_call: Event = field(default_factory=_released)
    reply_ready: Event = field(default_factory=Event)
    forward_reply: Event = field(default_factory=_released)
    lost_ack: Event = field(default_factory=Event)
    dropped_ack_release: Event = field(default_factory=_released)
    drop_ack_once: bool = False
    replies: list[str] = field(default_factory=list)


def _certificates(tmp_path: Path) -> tuple[ssl.SSLContext, str]:
    now = datetime.now(timezone.utc)
    issuer = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "Synthetic runner test authority")])
    authority_key = ec.generate_private_key(ec.SECP256R1())
    authority = (
        x509.CertificateBuilder().subject_name(issuer).issuer_name(issuer).public_key(authority_key.public_key())
        .serial_number(x509.random_serial_number()).not_valid_before(now - timedelta(minutes=5))
        .not_valid_after(now + timedelta(hours=1)).add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
        .sign(authority_key, hashes.SHA256())
    )
    guest_key = ec.generate_private_key(ec.SECP256R1())
    certificate = (
        x509.CertificateBuilder().subject_name(x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "127.0.0.1")]))
        .issuer_name(issuer).public_key(guest_key.public_key()).serial_number(x509.random_serial_number())
        .not_valid_before(now - timedelta(minutes=5)).not_valid_after(now + timedelta(hours=1))
        .add_extension(x509.SubjectAlternativeName([x509.IPAddress(ip_address("127.0.0.1"))]), critical=False)
        .sign(authority_key, hashes.SHA256())
    )
    cert_path, key_path = tmp_path / "synthetic.pem", tmp_path / "synthetic-key.pem"
    cert_path.write_bytes(certificate.public_bytes(serialization.Encoding.PEM))
    key_path.write_bytes(guest_key.private_bytes(
        serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption(),
    ))
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.minimum_version = ssl.TLSVersion.TLSv1_2
    tls.load_cert_chain(cert_path, key_path)
    return tls, authority.public_bytes(serialization.Encoding.PEM).decode()


@contextmanager
def _runner(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, *, broker: BrokerWitness | None = None):
    spec = importlib.util.spec_from_file_location("synthetic_process_supervisor", RUNNER / "supervisor.py")
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    monkeypatch.setitem(sys.modules, spec.name, module)
    spec.loader.exec_module(module)
    tls, ca_pem = _certificates(tmp_path)
    accept_calculation = Event()
    started = Event()
    guest_finished = Event()
    response_sent = Event()
    release_response = Event()
    stop_ready = Event()
    stop_reply = Event()
    stop_reply.set()
    transport_events: list[str] = []
    executions: list[str] = []
    drop_response = broker is None
    fake_unconfirmed = False

    class LocalGuest(module.Supervisor):
        def __init__(self) -> None:
            # Use the supervisor's actual admission, deduplication, status,
            # cancellation and journal methods, without invoking Docker.
            self.db = sqlite3.connect(tmp_path / "invocations.sqlite3", check_same_thread=False)
            self.db.execute("CREATE TABLE jobs (id TEXT PRIMARY KEY, signature TEXT, receipt BLOB, updated REAL)")
            self.active = {}
            self.lock = Lock()

        def _execute(self, job) -> None:
            executions.append(job.identity)
            source = job.invocation["source"]
            result = {"status": "error", "stopped": True}
            try:
                # This stand-in is deliberately not a generic process launcher.
                dialogue = broker is not None and source in broker.scripts
                assert dialogue or (source in (COMPUTE, WAIT, UNDECLARED) and job.invocation["handles"] == {})
                if source == COMPUTE:
                    assert accept_calculation.wait(12)
                with subprocess.Popen(
                    [sys.executable, "-IBu", str(RUNNER / "sandbox.py")],
                    stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env={},
                ) as guest:
                    assert guest.stdin is not None and guest.stdout is not None
                    guest.stdin.write(module.encode(job.invocation))
                    guest.stdin.flush()
                    started.set()
                    if dialogue:
                        assert broker is not None and len(job.invocation["handles"]) == 1
                        frame = json.loads(guest.stdout.readline())
                        call = frame["call"]
                        assert set(frame) == {"call"} and call["handle"] in job.invocation["handles"].values()
                        broker.call_ready.set()
                        assert broker.expose_call.wait(12)
                        with job.condition:
                            job.call = call
                            job.condition.wait_for(lambda: job.reply is not None or job.cancelled, timeout=16)
                            reply = job.reply
                            job.call = job.reply = None
                        if reply is not None:
                            broker.reply_ready.set()
                            assert broker.forward_reply.wait(10)
                            guest.stdin.write(reply)
                            guest.stdin.flush()
                    guest.stdin.close()
                    deadline = time.monotonic() + 10
                    while guest.poll() is None and not job.cancelled and time.monotonic() < deadline:
                        time.sleep(.015)
                    if guest.poll() is None:
                        guest.kill()
                    if guest.wait(timeout=2) == 0:
                        parsed = json.loads(guest.stdout.read())
                        result = {"status": "success", "stopped": True, **parsed}
            finally:
                with self.lock:
                    if job.cancelled:
                        result = {"status": "cancelled", "stopped": True}
                    with self.db:
                        self.db.execute("UPDATE jobs SET receipt=?, updated=? WHERE id=?",
                                        (module.encode(result), time.time(), job.identity))
                    self.active.pop(job.identity)
                    guest_finished.set()

    class WitnessHandler(module.RunnerHandler):
        def _respond(self, status, data) -> None:
            nonlocal drop_response, fake_unconfirmed
            transport_events.append(self.command)
            if broker is not None and self.command == "PUT" and "/calls/" in self.path:
                broker.replies.append(self.path)
                if broker.drop_ack_once and status == 200:
                    broker.drop_ack_once = False
                    broker.lost_ack.set()
                    assert broker.dropped_ack_release.wait(4)
                    self.close_connection = True
                    return
            if drop_response and self.command == "PUT" and status == 200:
                drop_response = False
                self.close_connection = True
                return
            if self.command == "GET" and fake_unconfirmed:
                fake_unconfirmed = False
                data = {"invocation_id": data["invocation_id"], "status": "success", "stopped": False,
                        "result": {"output": {"wrong": True}}, "diagnostic": SECRET_DIAGNOSTIC}
            if self.command == "GET" and data.get("status") == "success" and data.get("stopped") is True:
                response_sent.set()
                assert release_response.wait(3)
            if self.command == "DELETE" and data.get("status") == "cancelled" and data.get("stopped") is True:
                stop_ready.set()
                assert stop_reply.wait(3)
            super()._respond(status, data)

    class LocalServer(module.RunnerServer):
        def __init__(self, supervisor) -> None:
            self.supervisor, self.token, self.tls = supervisor, TOKEN.encode(), tls
            ThreadingHTTPServer.__init__(self, ("127.0.0.1", 0), WitnessHandler)

    supervisor = LocalGuest()
    with LocalServer(supervisor) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            def unconfirmed() -> None:
                nonlocal fake_unconfirmed
                fake_unconfirmed = True
            yield (f"https://127.0.0.1:{server.server_port}", ca_pem, accept_calculation, started, guest_finished,
                   response_sent, release_response, transport_events, executions, unconfirmed, stop_ready, stop_reply)
        finally:
            accept_calculation.set()
            release_response.set()
            stop_reply.set()
            if broker is not None:
                broker.expose_call.set()
                broker.forward_reply.set()
                broker.dropped_ack_release.set()
            for identity in executions:
                supervisor.cancel(identity)
            server.shutdown()
            thread.join(timeout=3)
            deadline = time.monotonic() + 3
            while supervisor.active and time.monotonic() < deadline:
                time.sleep(.015)
            assert not supervisor.active
            supervisor.db.close()


@pytest.mark.asyncio
@pytest.mark.usefixtures("committed_database")
async def test_remote_python_reconciles_real_frozen_job_and_requires_physical_stop(tmp_path, monkeypatch) -> None:
    assert settings.POSTGRES_DB.startswith("test_concurrency_")
    binary = runtime_binary()
    assert binary is not None
    with _runner(tmp_path, monkeypatch) as transport:
        (origin, ca, accept_calculation, started, guest_finished, response_ready, response_release,
         requests, executions, unconfirmed, _, _) = transport
        runner_identity = sha256(origin.encode()).hexdigest()

        async def seed(source: str):
            async with get_db_session() as db:
                who = uuid4().hex[:12]
                user = UserModel(email=f"synthetic-python-{who}@example.test", is_active=True, hashed_password="unused")
                title = Title(label=f"Synthetic Process {who}", gender="M")
                db.add_all([user, title])
                await db.flush()
                agent = Agent(code=f"process-synthetic-{who}", title_id=title.id,
                              user_id=user.id, first_name="Synthetic", last_name="Process")
                db.add(agent)
                await db.flush()
                nodes = [Node(id="open", kind="start"),
                         Node(id="calc", kind="python", inputs=["amount"], outputs=["total"], config={"code": source}),
                         Node(id="end", kind="end")]
                workflow = Workflow(schema_version="galaris.bpmn/v2", variables=[
                    Variable(name="amount", type="int", nullable=False),
                    Variable(name="total", type="int", nullable=False)], nodes=nodes,
                    flows=[Flow(id="a", source="open", target="calc"), Flow(id="b", source="calc", target="end")])
                workflow.inputs = ["amount"]
                workflow.outputs = ["total"]
                xml = to_bpmn(workflow, f"process_{who}")
                frozen = compile_bpmn(xml).model_dump(mode="json", exclude_none=True)
                definition = await create_definition(actor_agent_id=agent.id, title="Synthetic calculation", xml=xml)
                run_id, node_id, lease = uuid4(), uuid4(), uuid4().hex
                invocation = str(uuid5(node_id, "activity"))
                now = datetime.now(timezone.utc)
                db.add(ProcessRun(id=run_id, process_id=definition.id, launcher_agent_id=agent.id,
                                  engine_code="galaris", correlation_id=uuid4().hex, callback_token="synthetic-only",
                                  status="running", data={"untouched": {"type": "bool", "value": True}},
                                  launch_snapshot={"definition": {"graph": frozen}},
                                  engine_metadata={"native": {"initialized": True, "status": "running", "lease": lease,
                                                               "lease_until": (now + timedelta(seconds=90)).isoformat()}}))
                await db.flush()
                db.add(ProcessNodeRun(id=node_id, run_id=run_id, occurrence=str(node_id), node_key="calc",
                                      status="waiting", started_at=now,
                                      context={"body_path": [], "code_jobs": {"activity": {
                                          "id": invocation, "values": {"input": {"amount": {"type": "int", "value": 21}},
                                              "input_files": [], "output": {}, "output_files": []},
                                          "runner": runner_identity, "created": now.isoformat(),
                                          "submitted": False, "handles": {},
                                      }}}))
                return run_id, node_id, lease, invocation

        async def step(run_id: UUID, node_id: UUID, lease: str | None, *,
                       certificate: str | None = ca, endpoint: str = origin):
            result = await run_postgres_command(binary, "process-python-step", {
                "runner": {"origin": endpoint, "token": TOKEN, "ca_certificate_pem": certificate},
                "target": {"run_id": str(run_id), "occurrence_id": str(node_id), "lease": lease},
            }, timeout=9)
            assert SECRET_DIAGNOSTIC.encode() not in result and TOKEN.encode() not in result
            return json.loads(result)

        async def checkpoint(node_id: UUID):
            async with get_db_session() as db:
                node = await db.get(ProcessNodeRun, node_id)
                assert node is not None and node.status == "waiting" and node.output is None
                return node.context["code_jobs"]["activity"]

        run_id, node_id, lease, invocation = await seed(COMPUTE)
        assert await step(run_id, node_id, "different-worker") == {"state": "stale"}
        moved_runner = "https://127.0.0.1:1"
        assert await step(run_id, node_id, lease, endpoint=moved_runner) == {
            "state": "fault", "code": "remote_python_unavailable", "retryable": False,
        }
        tls_failure = await step(run_id, node_id, lease, certificate=None)
        assert tls_failure == {"state": "fault", "code": "remote_python_unreachable", "retryable": True}
        assert not requests
        assert await step(run_id, node_id, lease) == tls_failure  # PUT accepted remotely, acknowledgement lost.
        assert not (await checkpoint(node_id))["submitted"]
        assert (await step(run_id, node_id, lease))["state"] == "waiting"
        assert requests == ["PUT", "PUT"] and executions == [invocation]
        unconfirmed()
        assert await step(run_id, node_id, lease) == {"state": "waiting", "status": "success"}
        assert "result" not in await checkpoint(node_id)
        accept_calculation.set()
        assert await asyncio.to_thread(guest_finished.wait, 3)
        waiting = asyncio.create_task(step(run_id, node_id, lease))
        try:
            assert await asyncio.to_thread(response_ready.wait, 2)
            newer = uuid4().hex
            async with get_db_session() as db:
                run = await db.get(ProcessRun, run_id)
                assert run is not None
                run.engine_metadata = {"native": {**run.engine_metadata["native"], "lease": newer}}
        finally:
            response_release.set()
        assert await waiting == {"state": "stale"}
        assert "result" not in await checkpoint(node_id)
        assert await step(run_id, node_id, newer) == {"state": "completed"}
        result = await checkpoint(node_id)
        assert result["stopped"] and result["result"]["output"] == {"total": {"type": "int", "value": 42}}
        before = requests.copy()
        assert await step(run_id, node_id, newer) == {"state": "completed"}
        assert await step(run_id, node_id, newer, endpoint=moved_runner) == {"state": "completed"}
        assert requests == before and executions == [invocation]
        async with get_db_session() as db:
            record = await db.get(ProcessRun, run_id)
            assert record is not None and record.status == "running"
            assert record.data == {"untouched": {"type": "bool", "value": True}}

        started.clear()
        stop_run, stop_node, stop_lease, stop_invocation = await seed(WAIT)
        assert (await step(stop_run, stop_node, stop_lease))["state"] == "waiting"
        assert await asyncio.to_thread(started.wait, 3)
        async with get_db_session() as db:
            run = await db.get(ProcessRun, stop_run)
            assert run is not None
            run.engine_metadata = {"native": {**run.engine_metadata["native"], "cancel_requested": True}}
        async with asyncio.timeout(5):
            while (stopped := await step(stop_run, stop_node, None))["state"] == "waiting":
                await asyncio.sleep(.04)
        assert stopped == {"state": "stopped", "status": "cancelled"}
        assert (await checkpoint(stop_node))["stopped"]
        assert "result" not in await checkpoint(stop_node) and executions == [invocation, stop_invocation]
        assert requests.count("DELETE") >= 1


@pytest.mark.asyncio
@pytest.mark.usefixtures("native_storage_mounts")
async def test_standalone_process_executes_isolated_python_from_the_public_launch(tmp_path, monkeypatch) -> None:
    from sqlalchemy import func, select
    from app.process.tests.test_native_process_execution import inspect_run, listener, until_terminal
    from core.user import create_access_token
    from tests.authorization_fixtures import grant_privileges
    assert settings.POSTGRES_DB.startswith("test_concurrency_")
    with _runner(tmp_path, monkeypatch) as transport:
        (origin, ca, accept_calculation, started, _, _, response_release,
         requests, executions, _, stop_ready, stop_reply) = transport
        certificate = tmp_path / "synthetic-runner-ca.pem"
        certificate.write_text(ca)
        runtime = {"PROCESS_PYTHON_RUNNER_URL": origin, "PROCESS_PYTHON_RUNNER_TOKEN": TOKEN,
                   "SSL_CERT_FILE": str(certificate)}

        async def seed(source: str, *, broker: bool = False):
            async with get_db_session() as db:
                who = uuid4().hex[:12]
                user = UserModel(email=f"synthetic-process-http-{who}@example.test", is_active=True, hashed_password="unused")
                title = Title(label=f"Synthetic Process HTTP {who}", gender="M")
                db.add_all([user, title])
                await db.flush()
                agent = Agent(code=f"process-http-{who}", title_id=title.id,
                              user_id=user.id, first_name="Synthetic", last_name="Process")
                db.add(agent)
                await db.flush()
                await grant_privileges(db, user.id, "PROCESS_LAUNCH", "PROCESS_READ")
                config = {"code": source}
                if broker:
                    config["capabilities"] = {
                        "unavailable": {"kind": "mcp", "operation": "not_executed"},
                        "second": {"kind": "rest", "operation": "not-called"},
                    }
                graph = Workflow(schema_version="galaris.bpmn/v2", variables=[
                    Variable(name="amount", type="int", nullable=False),
                    Variable(name="total", type="int", nullable=False),
                ], nodes=[
                    Node(id="entry", kind="start", inputs=["amount"]),
                    Node(id="calc", kind="python", inputs=["amount"], outputs=["total"], config=config),
                    Node(id="finish", kind="end", outputs=["total"]),
                ], flows=[Flow(id="start", source="entry", target="calc"), Flow(id="done", source="calc", target="finish")])
                definition = await create_definition(actor_agent_id=agent.id, title="Synthetic isolated calculation", graph=graph)
                token = create_access_token({"sub": user.email, "user_id": user.id, "auth_version": user.auth_version})
                return definition.code, agent.id, {"Authorization": f"Bearer {token}"}

        code, agent, headers = await seed(COMPUTE)
        payload = {"agent_id":agent, "input":{"amount":{"type":"int","value":21}}, "idempotency_key":"synthetic-python-launch"}
        launch = f"/api/processes/internal/definitions/{code}/runs"
        async with listener({"PROCESS_PYTHON_RUNNER_URL":"", "PROCESS_PYTHON_RUNNER_TOKEN":""}) as (_, http):
            unavailable = await http.post(launch, headers=headers, json=payload)
            assert unavailable.status_code == 503, unavailable.text
        async with get_db_session() as db:
            assert await db.scalar(select(func.count(ProcessStartJob.id))) == 0

        async with listener(runtime) as (process, http):
            response = await http.post(launch, headers=headers, json=payload)
            assert response.status_code == 202, response.text
            identity = UUID(response.json()["run_id"])
            async with asyncio.timeout(5):
                while not requests or not executions:
                    await asyncio.sleep(.025)
            assert requests == ["PUT"]
            async with get_db_session() as db:
                node = await db.scalar(select(ProcessNodeRun).where(
                    ProcessNodeRun.run_id == identity, ProcessNodeRun.node_key == "calc"))
                assert node is not None
                frozen = node.context["code_jobs"]["activity"]
                assert frozen["id"] == str(uuid5(node.id, "activity")) and not frozen["submitted"]
                assert frozen["values"]["input"] == payload["input"] and frozen["handles"] == {}
            process.kill()
            assert await asyncio.wait_for(process.wait(), 5) != 0

        # The runner retained the original key while the first backend died.
        # The resumed worker must reuse it before integrating the typed result.
        response_release.set()
        async with listener(runtime) as (_, http):
            async with asyncio.timeout(12):
                while requests.count("PUT") < 2:
                    await asyncio.sleep(.03)
            accept_calculation.set()
            result = await until_terminal(http, identity, headers)
            assert result["status"] == "success", result
            assert result["output"] == {"total": {"type": "int", "value": 42}}
            assert result["node_statuses"] == {"entry": "success", "calc": "success", "finish": "success"}
            assert result["data_revision"] == 2 and result["data"]["total"] == {"type":"int","value":42}
            assert len(executions) == 1 and requests.count("PUT") == 2 and "GET" in requests
            assert requests.count("DELETE") == 0
            async with get_db_session() as db:
                attempt = (await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun).where(
                    ProcessNodeRun.run_id == identity))).one()
                assert attempt.status == "completed" and attempt.receipt == result["output"]
                change = (await db.scalars(select(ProcessVariableChange).where(
                    ProcessVariableChange.run_id == identity,ProcessVariableChange.name == "total"))).one()
                assert change.origin == "run" and change.value == result["output"]["total"]

            stop_code, stop_agent, stop_auth = await seed(WAIT)
            started.clear()
            node = await http.post(f"/api/processes/internal/definitions/{stop_code}/runs", headers=stop_auth,
                                   json={**payload, "agent_id":stop_agent})
            assert node.status_code == 202, node.text
            stop_id = UUID(node.json()["run_id"])
            assert await asyncio.to_thread(started.wait, 4)
            cancel = f"/api/processes/internal/runs/{stop_id}/cancel"
            assert (await http.post(cancel, headers=headers)).status_code == 403
            stop_reply.clear()
            try:
                cancelled = await http.post(cancel, headers=stop_auth)
                assert cancelled.status_code == 200 and cancelled.json() == {"id":str(stop_id), "status":"cancelling"}
                assert await asyncio.to_thread(stop_ready.wait, 3)
                assert (await inspect_run(http,stop_id,stop_auth))["status"] == "cancelling"
            finally:
                stop_reply.set()
            stopped = await until_terminal(http, stop_id, stop_auth)
            assert stopped["status"] == "cancelled" and stopped["output"] is None
            assert stopped["node_statuses"] == {"entry":"success", "calc":"cancelled"}
            assert "DELETE" in requests and len(executions) == 2
            denied_code, denied_agent, denied_auth = await seed(COMPUTE, broker=True)
            denied = await http.post(f"/api/processes/internal/definitions/{denied_code}/runs", headers=denied_auth,
                                     json={**payload, "agent_id":denied_agent})
            assert denied.status_code == 422, denied.text
            assert len(executions) == 2
            bad_code, bad_agent, bad_auth = await seed(UNDECLARED)
            bad = await http.post(f"/api/processes/internal/definitions/{bad_code}/runs", headers=bad_auth,
                                  json={**payload, "agent_id":bad_agent})
            assert bad.status_code == 202, bad.text
            rejected = await until_terminal(http,UUID(bad.json()["run_id"]),bad_auth)
            assert rejected["status"] == "error" and rejected["error_code"] == "invalid_activity_output"
            assert rejected["output"] is None and "unapproved" not in rejected["data"]
            assert rejected["node_statuses"] == {"entry":"success","calc":"error"}
