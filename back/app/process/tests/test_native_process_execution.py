"""Use the browser's real Process launch API against disposable PostgreSQL."""

import asyncio
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
import os
from uuid import UUID

import httpx
import pytest
from sqlalchemy import func, select, text

from app.agent import Agent, Title
from app.process.bpmn import Flow, Node, Workflow
from app.process.models import ProcessNodeRun, ProcessRun, ProcessRunEvent, ProcessStartJob
from app.process.native_definitions import create as publish_process
from app.process.values import Variable
from core.database import get_db_session
from core.native_runtime import runtime_binary
from core.settings import settings
from core.user import UserModel, create_access_token
from tests.authorization_fixtures import grant_privileges
from tests.native_storage import native_storage_mounts as native_storage_mounts


def forecast_process() -> Workflow:
    return Workflow(
        schema_version="galaris.bpmn/v2",
        variables=[Variable(name="approved", type="bool", nullable=False),
                   Variable(name="forecast", type="int", nullable=False)],
        nodes=[
            Node(id="entry", kind="start", inputs=["approved", "forecast"]),
            Node(id="branch", kind="if"),
            Node(id="approved", kind="end", outputs=["forecast"]),
            Node(id="declined", kind="end", outputs=["approved"]),
        ],
        flows=[
            Flow(id="check", source="entry", target="branch"),
            Flow(id="confirm", source="branch", target="approved", condition="data.approved.value"),
            Flow(id="decline", source="branch", target="declined"),
        ],
    )


@asynccontextmanager
async def listener(environment: dict[str, str] | None = None) -> AsyncIterator[tuple[asyncio.subprocess.Process, httpx.AsyncClient]]:
    assert settings.APP_ENV == "test" and settings.POSTGRES_DB.startswith("test_concurrency_")
    binary = runtime_binary()
    assert binary is not None
    process = await asyncio.create_subprocess_exec(
        str(binary), "serve-native-http", "127.0.0.1:0",
        env={**os.environ, **(environment or {}), "PATH": "/nonexistent", "POSTGRES_DB": settings.POSTGRES_DB},
        stderr=asyncio.subprocess.PIPE,
    )
    try:
        assert process.stderr is not None
        prefix = b"Native HTTP listening on "
        async with asyncio.timeout(10):
            line = await process.stderr.readline()
        assert line.startswith(prefix), line.decode(errors="replace").strip()
        endpoint = "http://" + line[len(prefix):].strip().decode("ascii")
        async with httpx.AsyncClient(base_url=endpoint, timeout=5, trust_env=False) as http:
            yield process, http
    finally:
        if process.returncode is None:
            process.terminate()
            try:
                await asyncio.wait_for(process.wait(), 12)
            finally:
                if process.returncode is None:
                    process.kill()
                    await process.wait()


async def inspect_run(http: httpx.AsyncClient, run_id: UUID, headers: dict[str, str]) -> dict:
    response = await http.get(f"/api/processes/internal/runs/{run_id}", headers=headers)
    assert response.status_code == 200, response.text
    return response.json()


async def until_terminal(http: httpx.AsyncClient, run_id: UUID, headers: dict[str, str]) -> dict:
    async with asyncio.timeout(12):
        while True:
            observed = await inspect_run(http, run_id, headers)
            if observed["status"] in {"success", "error", "cancelled"}:
                return observed
            await asyncio.sleep(.075)


@pytest.mark.asyncio
@pytest.mark.usefixtures("native_storage_mounts")
async def test_standalone_process_launch_uses_the_canonical_bpmn_contract() -> None:
    async with get_db_session() as db:
        owner = UserModel(email="native-process-operator@example.test", hashed_password="unused", is_active=True)
        stranger = UserModel(email="native-process-stranger@example.test", hashed_password="unused", is_active=True)
        title = Title(label="Synthetic Process Agent", gender="M")
        db.add_all([owner, stranger, title])
        await db.flush()
        agent = Agent(code="native-forecast-agent", title_id=title.id, user_id=owner.id,
                      first_name="Synthetic", last_name="Forecast")
        db.add(agent)
        await db.flush()
        await grant_privileges(db, owner.id, "PROCESS_LAUNCH", "PROCESS_READ")
        await grant_privileges(db, stranger.id, "PROCESS_LAUNCH", "PROCESS_READ")
        definition = await publish_process(actor_agent_id=agent.id, title="Synthetic forecast admission",
                                           graph=forecast_process())
        unsupported = forecast_process()
        unsupported.flows[1].condition = "not data.approved.value"
        other = await publish_process(actor_agent_id=agent.id, title="Synthetic unsupported Process",
                                      graph=unsupported)
        code, other_code = definition.code, other.code
        token = create_access_token({"sub": owner.email, "user_id": owner.id, "auth_version": owner.auth_version})
        outside = create_access_token({"sub": stranger.email, "user_id": stranger.id, "auth_version": stranger.auth_version})
        agent_id = agent.id
        # Stop exactly at the durable branch boundary. The installed marker
        # exists only in this test database, never in the application schema.
        await db.execute(text("""
            CREATE FUNCTION synthetic_wait_for_process_branch() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN
              IF NEW.node_key = 'branch' AND NEW.status = 'success' THEN
                PERFORM pg_advisory_xact_lock(132, 48);
              END IF;
              RETURN NEW;
            END $$;
        """))
        await db.execute(text("""
            CREATE TRIGGER synthetic_hold_process_branch BEFORE UPDATE ON process_node_runs
            FOR EACH ROW EXECUTE FUNCTION synthetic_wait_for_process_branch()
        """))

    headers = {"Authorization": f"Bearer {token}"}
    denied_headers = {"Authorization": f"Bearer {outside}"}
    launch = f"/api/processes/internal/definitions/{code}/runs"
    payload = {"agent_id": agent_id, "input": {"approved": {"type": "bool", "value": True},
                                              "forecast": {"type": "int", "value": 42}},
               "idempotency_key": "synthetic-forecast-approved"}
    async with listener() as (process, http), get_db_session() as gate:
        await gate.execute(text("SELECT pg_advisory_xact_lock(132, 48)"))
        assert (await http.get("/api/health/ready")).status_code == 200
        assert (await http.post(launch, headers=denied_headers, json=payload)).status_code == 403
        assert (await http.post(launch, headers=headers, json={**payload, "input": {"approved": True}})).status_code == 422
        assert (await http.post(f"/api/processes/internal/definitions/{other_code}/runs",
                                headers=headers, json=payload)).status_code == 422
        async with get_db_session() as db:
            assert await db.scalar(select(func.count(ProcessRun.id))) == 0
            assert await db.scalar(select(func.count(ProcessStartJob.id))) == 0
        response = await http.post(launch, headers=headers, json=payload)
        assert response.status_code == 202, response.text
        admitted = response.json()
        assert admitted["status"] == "queued" and admitted["tool"] == "galaris" and not admitted["deduplicated"]
        identity = UUID(admitted["run_id"])
        replay = await http.post(launch, headers=headers, json=payload)
        assert replay.status_code == 202 and replay.json()["run_id"] == str(identity) and replay.json()["deduplicated"]
        async with asyncio.timeout(6):
            while not await gate.scalar(text("""
                SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype='advisory'
                   AND NOT granted AND classid=132 AND objid=48)
            """)):
                await asyncio.sleep(.025)
        observed = await inspect_run(http, identity, headers)
        assert observed["status"] == "running" and observed["output"] is None
        assert observed["node_statuses"] == {"entry": "success", "branch": "ready"}
        assert (await http.get(f"/api/processes/internal/runs/{identity}", headers=denied_headers)).status_code == 403
        async with get_db_session() as db:
            before_restart = await db.get(ProcessRun, identity)
            assert before_restart is not None and before_restart.engine_metadata["native"]["lease"]
            original_lease = before_restart.engine_metadata["native"]["lease"]

        process.kill()
        assert await asyncio.wait_for(process.wait(), 5) != 0
        await gate.rollback()

    async with listener() as (_, http):
        completed = await until_terminal(http, identity, headers)
        assert completed["status"] == "success" and completed["output"] == {"forecast": {"type": "int", "value": 42}}
        assert completed["node_statuses"] == {"entry": "success", "branch": "success", "approved": "success"}
        receipts = [item["payload"] for item in completed["events"] if item["type"] == "node.completed"]
        assert [receipt["node"] for receipt in receipts] == ["entry", "branch", "approved"]
        assert receipts[1]["branch"] == {"flow": "confirm", "decision": True}
        assert original_lease not in str(completed)
        declined = await http.post(launch, headers=headers, json={
            **payload, "input": {**payload["input"], "approved": {"type": "bool", "value": False}},
            "idempotency_key": "synthetic-forecast-declined",
        })
        assert declined.status_code == 202, declined.text
        decline_id = UUID(declined.json()["run_id"])
        result = await until_terminal(http, decline_id, headers)
        assert result["status"] == "success" and result["output"] == {"approved": {"type": "bool", "value": False}}
        assert result["node_statuses"] == {"entry": "success", "branch": "success", "declined": "success"}
        assert (await inspect_run(http, identity, headers))["output"] == completed["output"]

    async with get_db_session() as db:
        assert await db.scalar(select(func.count(ProcessRun.id))) == 2
        assert await db.scalar(select(func.count(ProcessStartJob.id)).where(ProcessStartJob.status == "done")) == 2
        assert await db.scalar(select(func.count(ProcessNodeRun.id))) == 6
        assert await db.scalar(select(func.count(ProcessRunEvent.id)).where(ProcessRunEvent.event_type == "node.completed")) == 6
        durable = await db.get(ProcessRun, identity)
        assert durable is not None and "lease" not in durable.engine_metadata["native"]
        assert durable.engine_metadata["native"]["end_results"] == {
            completed["nodes"][-1]["id"]: completed["output"],
        }
