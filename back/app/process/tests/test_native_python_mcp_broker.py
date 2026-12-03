"""MCP-backed ScriptTask using the live read catalogue and the HTTPS runner."""

import asyncio
from dataclasses import dataclass, field
from uuid import UUID, uuid4

from aiohttp import web
from aiohttp.test_utils import TestServer
import pytest
import pytest_asyncio

from app.agent import Agent, Title
from app.connection.models import Connection, ConnectionFunctionState, ConnectionParam, ServiceFunctionState
from app.process.bpmn import Flow, Node, Workflow
from app.process.native_definitions import create as create_definition
from app.process.tests.test_native_process_execution import listener, until_terminal
from app.process.tests.test_native_python_broker import journal
from app.process.tests.test_native_remote_python import BrokerWitness, TOKEN, _runner
from app.process.values import Variable
from app.services.models import Service
from app.services.schemas import McpAuth, McpConfig
from core.database import get_db_session
from core.settings import settings
from core.user import UserModel, create_access_token
from tests.authorization_fixtures import grant_privileges
from tests.native_storage import native_storage_mounts as native_storage_mounts


READ = "read_inspection"
MUTATION = "edit_inspection"
UNAPPROVED = "live_only"
CREDENTIAL = "synthetic-process-mcp-account-token"
SCHEMA = {"type":"object","properties":{"entry":{"type":"string","maxLength":40}},
          "required":["entry"],"additionalProperties":False}
SCRIPT = '''entry = input["mode"]["value"]
arguments = {"entry": entry}
if entry == "bad-schema":
    arguments["undeclared"] = True
record = call_service("lookup", arguments)
output = {"total": {"type": "int", "value": record["score"]}}
'''


@dataclass
class Witness:
    opened: list[str] = field(default_factory=list)
    closed: list[str] = field(default_factory=list)
    calls: list[tuple[str, str, str]] = field(default_factory=list)
    discovered: asyncio.Event = field(default_factory=asyncio.Event)
    release_catalogue: asyncio.Event = field(default_factory=asyncio.Event)
    withheld: asyncio.Event = field(default_factory=asyncio.Event)
    release_call: asyncio.Event = field(default_factory=asyncio.Event)


@pytest_asyncio.fixture
async def synthetic_streamable_mcp():
    witness = Witness()
    witness.release_catalogue.set()
    sessions: dict[str, set[str]] = {}

    async def streamable(request: web.Request) -> web.Response:
        assert request.headers.get("Authorization") == f"Bearer {CREDENTIAL}"
        session = request.headers.get("Mcp-Session-Id")
        version = request.headers.get("Mcp-Protocol-Version")
        if request.method == "DELETE":
            assert session in sessions and version == "2025-11-25"
            witness.closed.append(session)
            del sessions[session]
            return web.Response(status=204)
        frame = await request.json()
        identifier, method = frame.get("id"), frame["method"]
        response = {"jsonrpc":"2.0","id":identifier}
        assert frame["jsonrpc"] == "2.0"
        if method == "server/discover":
            return web.json_response({**response,"error":{"code":-32601,"message":"Use initialization"}})
        if method == "initialize":
            assert session is None and frame["params"]["capabilities"] == {}
            session = f"synthetic-process-mcp-{len(witness.opened)+1}"
            sessions[session] = set()
            witness.opened.append(session)
            return web.json_response({**response,"result":{
                "protocolVersion":"2025-11-25","capabilities":{"tools":{}},
                "serverInfo":{"name":"Synthetic inspections","version":"1.0.0"},
            }}, headers={"Mcp-Session-Id":session})
        assert session in sessions and version == "2025-11-25"
        state = sessions[session]
        if method == "notifications/initialized":
            state.add("initialized")
            return web.Response(status=202)
        assert "initialized" in state and identifier is not None
        if method == "tools/list":
            witness.discovered.set()
            await asyncio.wait_for(witness.release_catalogue.wait(), 4)
            state.add("listed")
            return web.json_response({**response,"result":{"tools":[
                {"name":tool,"inputSchema":SCHEMA,"annotations":{
                    "readOnlyHint":tool != MUTATION,"destructiveHint":tool == MUTATION,
                }} for tool in (READ, MUTATION, UNAPPROVED)
            ]}})
        assert method == "tools/call" and "listed" in state
        tool, arguments = frame["params"]["name"], frame["params"]["arguments"]
        entry = arguments["entry"]
        witness.calls.append((session,tool,entry))
        assert tool == READ and set(arguments) == {"entry"}
        if entry == "withhold":
            witness.withheld.set()
            await asyncio.wait_for(witness.release_call.wait(), 14)
        return web.json_response({**response,"result":{
            "content":[{"type":"text","text":f"Synthetic inspection 42. {CREDENTIAL}"}],
            "structuredContent":{"score":42},"isError":False,
        }})

    app = web.Application()
    app.router.add_route("*", "/read-mcp", streamable)
    async with TestServer(app, host="127.0.0.1") as endpoint:
        try:
            yield endpoint, witness
        finally:
            witness.release_catalogue.set()
            witness.release_call.set()


@pytest.mark.asyncio
@pytest.mark.usefixtures("native_storage_mounts")
async def test_script_task_uses_only_the_live_admitted_streamable_read(tmp_path, monkeypatch, synthetic_streamable_mcp) -> None:
    assert settings.POSTGRES_DB.startswith("test_concurrency_")
    endpoint, upstream = synthetic_streamable_mcp
    async with get_db_session() as db:
        slug = uuid4().hex[:12]
        user = UserModel(email=f"synthetic-process-mcp-{slug}@example.test", is_active=True, hashed_password="unused")
        title = Title(label=f"Synthetic MCP broker {slug}", gender="M")
        db.add_all([user,title])
        await db.flush()
        agent = Agent(code=f"mcp-broker-{slug}", title_id=title.id, user_id=user.id, first_name="Synthetic", last_name="Broker")
        db.add(agent)
        await db.flush()
        await grant_privileges(db, user.id, "PROCESS_LAUNCH", "PROCESS_READ")
        headers = {"Authorization":f"Bearer {create_access_token({'sub':user.email,'user_id':user.id,'auth_version':user.auth_version})}"}
        agent_id = agent.id
        paths = {}
        for transport, operations in (("http",(READ,MUTATION,UNAPPROVED)), ("sse",(READ,))):
            # Synthetic records at the ordinary, signed-copy persistence
            # boundary. This test is not a second archive-signature verifier.
            service = Service(
                code=f"synthetic-{transport}-{slug}",label="Synthetic inspection Service",
                capabilities=[f"{transport}.mcp"],
                catalog={"version":"1.0.0","plugin_code":"synthetic.inspection","plugin_version":"1.0.0"},
                mcp_config=McpConfig(type=transport,url=str(endpoint.make_url("/read-mcp")),timeout=2,
                                     auth=McpAuth(type="bearer",param="token")).model_dump(mode="json"),
                connection_schema={"params":{"token":{"type":"password","label":"Synthetic read token","default":""}}},
            )
            db.add(service)
            await db.flush()
            connection = Connection(service_id=service.id,agent_id=agent_id,active=True)
            db.add(connection)
            await db.flush()
            db.add(ConnectionParam(connection_id=connection.id,param_name="token",param_value=CREDENTIAL))
            if transport == "http":
                http_account, http_service = connection.id, service.id
            for operation in operations:
                if operation != UNAPPROVED:
                    db.add(ServiceFunctionState(service_id=service.id,function_name=operation,
                                                enabled=True,state="enabled"))
                graph = Workflow(
                    schema_version="galaris.bpmn/v2",
                    variables=[Variable(name="mode",type="string",nullable=False),
                               Variable(name="total",type="int",nullable=False)],
                    nodes=[Node(id="start",kind="start",inputs=["mode"]),
                           Node(id="survey",kind="python",inputs=["mode"],outputs=["total"],config={
                               "code":SCRIPT,
                               "capabilities":{"lookup":{"kind":"mcp","operation":f"{service.code}_{operation}"}},
                           }),
                           Node(id="finish",kind="end",outputs=["total"])],
                    flows=[Flow(id="ready",source="start",target="survey"),Flow(id="done",source="survey",target="finish")],
                )
                definition = await create_definition(actor_agent_id=agent_id,title="Synthetic inspection workflow",graph=graph)
                paths[transport,operation] = f"/api/processes/internal/definitions/{definition.code}/runs"

    async def launch(http, key, mode="normal", *, operation=READ, transport="http"):
        response = await http.post(paths[transport,operation],headers=headers,json={
            "agent_id":agent_id,"idempotency_key":f"synthetic-mcp-{key}",
            "input":{"mode":{"type":"string","value":mode}},
        })
        assert response.status_code == 202, response.text
        return UUID(response.json()["run_id"])

    witness = BrokerWitness((SCRIPT,))
    witness.drop_ack_once = True
    witness.dropped_ack_release.clear()
    with _runner(tmp_path,monkeypatch,broker=witness) as transport:
        origin, ca, _, _, _, _, release_response, _, invocations, _, _, _ = transport
        release_response.set()
        trust = tmp_path / "synthetic-mcp-runner-ca.pem"
        trust.write_text(ca)
        runtime = {"PROCESS_PYTHON_RUNNER_URL":origin,"PROCESS_PYTHON_RUNNER_TOKEN":TOKEN,"SSL_CERT_FILE":str(trust)}

        async with listener(runtime) as (process,http):
            recovered = await launch(http,"lost-python-reply")
            assert await asyncio.to_thread(witness.lost_ack.wait,6)
            state, receipt, events = await journal(recovered)
            assert state == "broker_returned" and receipt["connection_id"] == http_account and receipt["service_id"] == http_service
            assert receipt["reply"] == {"status":"completed","output":{"score":42}} and CREDENTIAL not in str(receipt)
            assert events[0] == {"node":"survey","capability":"lookup","kind":"mcp"} and len(events) == 2
            [session] = upstream.opened
            assert upstream.calls == [(session,READ,"normal")] and upstream.closed == [session]
            process.kill()
            assert await asyncio.wait_for(process.wait(),5) != 0
        witness.dropped_ack_release.set()

        async with listener(runtime) as (_,http):
            run = await until_terminal(http,recovered,headers)
            assert run["status"] == "success" and run["output"] == {"total":{"type":"int","value":42}}
            assert witness.replies == [witness.replies[0]] * 2 and len(invocations) == 1
            assert len(upstream.calls) == 1 and upstream.opened == upstream.closed == [session]

            for key, operation, mode in (("mutation",MUTATION,"normal"),("invalid-arguments",READ,"bad-schema")):
                run = await until_terminal(http,await launch(http,key,mode,operation=operation),headers)
                assert run["status"] == "error" and run["output"] is None
            assert len(upstream.opened) == 3 and upstream.opened == upstream.closed and len(upstream.calls) == 1

            for key, operation, transport_name in (("live-only",UNAPPROVED,"http"),("wrong-transport",READ,"sse")):
                run = await until_terminal(http,await launch(http,key,operation=operation,transport=transport_name),headers)
                assert run["status"] == "error" and run["output"] is None
            assert len(upstream.opened) == 3 and len(upstream.calls) == 1

            upstream.discovered.clear()
            upstream.release_catalogue.clear()
            denied = await launch(http,"revocation-during-discovery")
            await asyncio.wait_for(upstream.discovered.wait(),5)
            async with get_db_session() as db:
                policy = ConnectionFunctionState(connection_id=http_account,function_name=READ,enabled=False,state="disabled")
                db.add(policy)
                await db.flush()
                policy_id = policy.id
            upstream.release_catalogue.set()
            run = await until_terminal(http,denied,headers)
            assert run["status"] == "error" and run["output"] is None
            assert len(upstream.opened) == 4 and upstream.opened == upstream.closed and len(upstream.calls) == 1
            async with get_db_session() as db:
                await db.delete(await db.get_one(ConnectionFunctionState,policy_id))

        # A normal supervisor stop drains a timed-out tool and actually
        # closes that same stateful session before process termination.
        async with listener(runtime) as (process,http):
            drained = await launch(http,"graceful-drain","withhold")
            await asyncio.wait_for(upstream.withheld.wait(),5)
            graceful_session = upstream.calls[-1][0]
            assert graceful_session not in upstream.closed
            started = asyncio.get_running_loop().time()
            process.terminate()
            assert await asyncio.wait_for(process.wait(),10) == 0
            assert graceful_session in upstream.closed
            print(f"Native shutdown and MCP DELETE during a withheld read: {asyncio.get_running_loop().time()-started:.2f} s")
        upstream.release_call.set()
        async with listener(runtime) as (_,http):
            withheld = await until_terminal(http,drained,headers)
            assert withheld["status"] == "error" and withheld["error_code"] == "effect_outcome_unknown"
            assert len(upstream.calls) == 2 and upstream.opened == upstream.closed

        # Hard kill before a tool receipt: no closure claim and no repeated
        # tool/call. The still-live synthetic provider observes the distinction.
        upstream.withheld.clear()
        upstream.release_call.clear()
        async with listener(runtime) as (process,http):
            uncertain = await launch(http,"hard-kill","withhold")
            await asyncio.wait_for(upstream.withheld.wait(),5)
            killed_session = upstream.calls[-1][0]
            assert (await journal(uncertain))[0] == "started"
            process.kill()
            assert await asyncio.wait_for(process.wait(),5) != 0
        upstream.release_call.set()
        async with listener(runtime) as (_,http):
            uncertain_run = await until_terminal(http,uncertain,headers)
            assert uncertain_run["status"] == "error" and uncertain_run["error_code"] == "effect_outcome_unknown"
            assert uncertain_run["output"] is None
            assert len(upstream.calls) == 3 and upstream.opened[-1] == killed_session and killed_session not in upstream.closed
