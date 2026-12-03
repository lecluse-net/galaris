"""Published native BPMN uses a live Service and never retries an uncertain read."""

import asyncio
from uuid import UUID, uuid4

from aiohttp import web
from aiohttp.test_utils import TestServer
import pytest
import pytest_asyncio
from sqlalchemy import select

from app.agent import Agent, Title
from app.connection.models import Connection, ConnectionFunctionState, ServiceFunctionState
from app.process.bpmn import Flow, Node, Workflow
from app.process.models import ProcessNodeAttempt, ProcessNodeRun, ProcessRunEvent
from app.process.native_definitions import create as create_definition
from app.process.tests.test_native_process_execution import listener, until_terminal
from app.process.tests.test_native_remote_python import BrokerWitness, TOKEN, _runner
from app.process.values import Variable
from app.services.models import Service
from app.services.rest_contracts import RestConfig
from core.authorize import Assignment
from core.database import get_db_session
from core.settings import settings
from core.user import UserModel, create_access_token
from tests.authorization_fixtures import grant_privileges
from tests.native_storage import native_storage_mounts as native_storage_mounts


SCRIPT = '''mode = input["mode"]["value"]
request = {"path": "item"}
if mode == "write":
    request["method"] = "POST"
if mode == "authority":
    request["path"] = "//127.0.0.1/forbidden"
if mode == "lost":
    request["path"] = "uncertain"
result = call_service("lookup", request)
output = {"total": {"type": "int", "value": result["body"]["score"]}}
'''


async def journal(run_id: UUID):
    async with get_db_session() as db:
        attempt = (await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun).where(
            ProcessNodeRun.run_id == run_id))).one()
        events = list(await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.run_id == run_id,
            ProcessRunEvent.event_type.in_(("python.capability.intent", "python.capability.receipt")))
            .order_by(ProcessRunEvent.id)))
        return attempt.status, attempt.receipt, [event.payload for event in events]


@pytest_asyncio.fixture
async def synthetic_rest():
    upstream = []
    uncertain = asyncio.Event()
    release_upstream = asyncio.Event()

    async def lookup(request: web.Request) -> web.Response:
        upstream.append((request.method, request.path))
        if request.path.endswith("/uncertain"):
            uncertain.set()
            await asyncio.wait_for(release_upstream.wait(), 12)
        return web.json_response({"score": 42})

    provider = web.Application()
    provider.router.add_route("*", "/synthetic/{item}", lookup)
    async with TestServer(provider, host="127.0.0.1") as endpoint:
        try:
            yield endpoint, upstream, uncertain, release_upstream
        finally:
            release_upstream.set()


@pytest.mark.asyncio
@pytest.mark.usefixtures("native_storage_mounts")
async def test_script_task_brokers_one_bootstrapped_service_read(tmp_path, monkeypatch, synthetic_rest) -> None:
    assert settings.POSTGRES_DB.startswith("test_concurrency_")
    endpoint, upstream, uncertain, release_upstream = synthetic_rest
    assert endpoint.host == "127.0.0.1"
    async with get_db_session() as db:
        slug = uuid4().hex[:12]
        user = UserModel(email=f"synthetic-process-broker-{slug}@example.test", is_active=True, hashed_password="unused")
        title = Title(label=f"Synthetic Broker {slug}", gender="M")
        service = Service(
            code=f"synthetic-read-{slug}", label="Synthetic read-only Service", capabilities=["rest.api"],
            rest_config=RestConfig(base_url=str(endpoint.make_url("/synthetic")), timeout=2).model_dump(mode="json"),
        )
        db.add_all([user, title, service])
        await db.flush()
        agent = Agent(code=f"broker-{slug}", title_id=title.id, user_id=user.id, first_name="Synthetic", last_name="Broker")
        db.add(agent)
        await db.flush()
        await grant_privileges(db, user.id, "PROCESS_LAUNCH", "PROCESS_READ")
        selected = (await db.scalars(select(Assignment).where(Assignment.user_id == user.id))).one()
        # A current permission on another role must not revive the immutable
        # launcher's selected role if its grant disappears mid-script.
        await grant_privileges(db, user.id, "PROCESS_LAUNCH", "PROCESS_READ")
        connection = Connection(service_id=service.id, agent_id=agent.id, active=True)
        db.add_all([connection, ServiceFunctionState(
            service_id=service.id, function_name="rest_request", enabled=True, state="enabled")])
        await db.flush()
        graph = Workflow(
            schema_version="galaris.bpmn/v2",
            variables=[Variable(name="mode", type="string", nullable=False),
                       Variable(name="total", type="int", nullable=False)],
            nodes=[Node(id="start", kind="start", inputs=["mode"]),
                   Node(id="survey", kind="python", inputs=["mode"], outputs=["total"], config={
                       "code": SCRIPT, "capabilities": {"lookup":{"kind":"rest","operation":service.code}},
                   }),
                   Node(id="finish", kind="end", outputs=["total"])],
            flows=[Flow(id="ready", source="start", target="survey"), Flow(id="done", source="survey", target="finish")],
        )
        definition = await create_definition(actor_agent_id=agent.id, title="Synthetic external read", graph=graph)
        scoped_claims = {"sub":user.email,"user_id":user.id,"auth_version":user.auth_version}
        selected_headers = {"Authorization": f"Bearer {create_access_token({**scoped_claims, 'role_id':selected.role_id})}"}
        observer_headers = {"Authorization": f"Bearer {create_access_token(scoped_claims)}"}
        launch_path = f"/api/processes/internal/definitions/{definition.code}/runs"
        agent_id, connection_id, selected_id, service_id = agent.id, connection.id, selected.id, service.id

    async def launch(http, key, mode="read", headers=selected_headers):
        response = await http.post(launch_path, headers=headers, json={
            "agent_id":agent_id,"idempotency_key":f"synthetic-broker-{key}",
            "input":{"mode":{"type":"string","value":mode}},
        })
        assert response.status_code == 202, response.text
        return UUID(response.json()["run_id"])

    async def wait_on(event) -> None:
        assert await asyncio.to_thread(event.wait, 6)

    witness = BrokerWitness((SCRIPT,), drop_ack_once=True)
    witness.dropped_ack_release.clear()
    with _runner(tmp_path, monkeypatch, broker=witness) as transport:
        origin, ca, _, _, _, _, release_terminal, _, executions, _, _, _ = transport
        release_terminal.set()
        root = tmp_path / "synthetic-broker-ca.pem"
        root.write_text(ca)
        runtime = {"PROCESS_PYTHON_RUNNER_URL":origin,"PROCESS_PYTHON_RUNNER_TOKEN":TOKEN,"SSL_CERT_FILE":str(root)}

        async with listener(runtime) as (process, http):
            recovered = await launch(http, "lost-reply")
            await wait_on(witness.lost_ack)
            assert upstream == [("GET", "/synthetic/item")] and len(executions) == 1
            state, receipt, events = await journal(recovered)
            assert state == "broker_returned" and receipt["connection_id"] == connection_id
            assert receipt["reply"]["output"]["body"] == {"score":42}
            assert events == [{"node":"survey","capability":"lookup","kind":"rest"},
                              {"node":"survey","capability":"lookup","status":"completed"}]
            process.kill()
            assert await asyncio.wait_for(process.wait(), 5) != 0
        witness.dropped_ack_release.set()

        async with listener(runtime) as (_, http):
            finished = await until_terminal(http, recovered, observer_headers)
            assert finished["status"] == "success", finished
            assert finished["output"] == {"total":{"type":"int","value":42}}
            assert witness.replies == [witness.replies[0]] * 2
            assert upstream == [("GET", "/synthetic/item")] and len(executions) == 1
            state, receipt, final_events = await journal(recovered)
            assert state == "completed" and receipt["broker"]["reply_sha256"] and final_events == events
            assert "reply" not in receipt["broker"] and "arguments" not in receipt["broker"]

            for mode in ("write", "authority"):
                malformed = await launch(http, mode, mode)
                denied = await until_terminal(http, malformed, observer_headers)
                assert denied["status"] == "error" and denied["output"] is None
            assert upstream == [("GET", "/synthetic/item")]

            # A connection revoked while the guest is running denies the
            # requested read at the live Services boundary.
            witness.call_ready.clear()
            witness.expose_call.clear()
            disabled = await launch(http, "connection-revoked")
            await wait_on(witness.call_ready)
            async with get_db_session() as db:
                record = await db.get(Connection, connection_id)
                assert record is not None
                record.active = False
            witness.expose_call.set()
            denied = await until_terminal(http, disabled, observer_headers)
            assert denied["status"] == "error" and denied["output"] is None
            assert upstream == [("GET", "/synthetic/item")]
            async with get_db_session() as db:
                record = await db.get(Connection, connection_id)
                assert record is not None
                record.active = True
                ask = ConnectionFunctionState(connection_id=connection_id, function_name="rest_request", enabled=False, state="ask")
                db.add(ask)
                await db.flush()
                ask_id = ask.id
            requires_approval = await launch(http, "ask")
            denied = await until_terminal(http, requires_approval, observer_headers)
            assert denied["status"] == "error" and denied["output"] is None and len(upstream) == 1
            async with get_db_session() as db:
                await db.delete(await db.get_one(ConnectionFunctionState, ask_id))

            # No fallback to a new account whose policy is enabled after
            # the already-read value came from an account since detached.
            witness.forward_reply.clear()
            witness.reply_ready.clear()
            wrong_account = await launch(http, "no-account-fallback")
            await wait_on(witness.reply_ready)
            async with get_db_session() as db:
                original = await db.get_one(Connection, connection_id)
                original.active, original.singleton_key = False, None
                await db.flush()
                db.add(Connection(service_id=service_id, agent_id=agent_id, active=True))
            witness.forward_reply.set()
            absent = await until_terminal(http, wrong_account, observer_headers)
            assert absent["status"] == "error" and absent["error_code"] == "capability_authorization_revoked"
            assert absent["output"] is None and "total" not in absent["data"] and len(upstream) == 2

            witness.forward_reply.clear()
            witness.reply_ready.clear()
            withdrawn = await launch(http, "role-revoked")
            await wait_on(witness.reply_ready)
            async with get_db_session() as db:
                await db.delete(await db.get_one(Assignment, selected_id))
            witness.forward_reply.set()
            withheld = await until_terminal(http, withdrawn, observer_headers)
            assert withheld["status"] == "error" and withheld["error_code"] == "capability_authorization_revoked"
            assert withheld["output"] is None and "total" not in withheld["data"] and len(upstream) == 3

        # A lost upstream response leaves a claimed effect, not permission
        # to repeat it. Resume by stopping the original guest, not another GET.
        async with listener(runtime) as (process, http):
            uncertain_run = await launch(http, "uncertain", "lost", observer_headers)
            await asyncio.wait_for(uncertain.wait(), 6)
            assert (await journal(uncertain_run))[0] == "started"
            process.kill()
            assert await asyncio.wait_for(process.wait(), 5) != 0
        release_upstream.set()
        async with listener(runtime) as (_, http):
            failed = await until_terminal(http, uncertain_run, observer_headers)
            assert failed["status"] == "error" and failed["error_code"] == "effect_outcome_unknown"
            assert failed["output"] is None and failed["node_statuses"] == {"start":"success","survey":"error"}
            assert upstream.count(("GET", "/synthetic/uncertain")) == 1 and len(upstream) == 4

        # A normal supervisor stop drains the current bounded dispatch. It
        # need not hold up the server until an unanswered upstream recovers.
        uncertain.clear()
        release_upstream.clear()
        async with listener(runtime) as (process, http):
            drained = await launch(http, "drain", "lost", observer_headers)
            await asyncio.wait_for(uncertain.wait(), 6)
            assert (await journal(drained))[0] == "started"
            loop = asyncio.get_running_loop()
            started_at = loop.time()
            process.terminate()
            try:
                assert await asyncio.wait_for(process.wait(), 12) == 0
                print(f"Native shutdown during a withheld REST read: {loop.time() - started_at:.2f} s")
            finally:
                release_upstream.set()
        async with listener(runtime) as (_, http):
            stopped = await until_terminal(http, drained, observer_headers)
            assert stopped["status"] == "error" and stopped["error_code"] == "effect_outcome_unknown"
            assert upstream.count(("GET", "/synthetic/uncertain")) == 2 and len(upstream) == 5
