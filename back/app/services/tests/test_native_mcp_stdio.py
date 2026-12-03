"""Qualify the mounted read without replacing its DB or subprocess."""

import asyncio
import sys
from contextlib import asynccontextmanager
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

import pytest
from fastmcp import Client
from fastmcp.server.providers.proxy import ProxyProvider, ProxyTool
from mcp.types import Tool

from app.agent import Agent, Title
from app.connection import facade as connections
from app.connection.models import Connection
from app.services import mcp_loader, native_mcp_stdio
from app.services.models import Service
from core.database import get_db_session
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["enabled", "rotate", "revoked", "interrupt", "excluded"])
async def test_mounted_stdio_read_stays_inside_its_current_permission(committed_database, tmp_path, monkeypatch, outcome):
    if runtime_binary(RuntimeFeature.MCP_STDIO_TRANSPORT) is None:
        pytest.skip("This image has no Rust MCP stdio runtime")
    trace = tmp_path / "synthetic-stdio-calls"
    fixture = Path(__file__).with_name("stdio_fixture.py")
    monkeypatch.setenv("MCP_FIXTURE_AMBIENT_SECRET", "synthetic never pass this")
    config = {
        "type": "stdio", "command": sys.executable, "args": [str(fixture), str(trace), outcome],
        "env": {"MCP_FIXTURE_VALUE": "synthetic configured"},
    }
    async with get_db_session() as db:
        suffix = uuid4().hex[:12]
        user = UserModel(email=f"stdio-{suffix}@example.test", hashed_password="synthetic", is_active=True)
        title = Title(label="Synthetic", gender="X")
        db.add_all([user, title])
        await db.flush()
        agent = Agent(user_id=user.id, title_id=title.id, code=f"stdio-{suffix}", first_name="Synthetic", last_name="Agent")
        service = Service(code=f"stdio_{suffix}", label="Synthetic stdio", mcp_config=config)
        db.add_all([agent, service])
        await db.flush()
        connection = Connection(agent_id=agent.id, service_id=service.id, active=True)
        db.add(connection)
        await db.flush()
        agent_id, service_id, service_code, connection_id = agent.id, service.id, service.code, connection.id
        await connections.set_connection_function_state(connection_id, "lookup", "enabled", commit=False)

    original_list = ProxyProvider._list_tools
    original_run = ProxyTool.run

    async def no_sdk_list(provider):
        if isinstance(provider, mcp_loader._ResilientProxyProvider) and provider._discovery_source == service_code:
            pytest.fail("The configured stdio provider used legacy discovery")
        return await original_list(provider)

    async def no_sdk_read(tool, arguments, context=None):
        if (tool._backend_name or tool.name) == "lookup":
            pytest.fail("The authorized stdio read fell back to the SDK")
        return await original_run(tool, arguments, context)

    monkeypatch.setattr(ProxyProvider, "_list_tools", no_sdk_list)
    monkeypatch.setattr(ProxyTool, "run", no_sdk_read)
    if outcome in {"rotate", "revoked"}:
        original_process = native_mcp_stdio._stdio_process

        @asynccontextmanager
        async def change_after_handshake(binary, command):
            async with original_process(binary, command) as process:
                receive = process.receive

                async def receive_with_policy_change(*kinds, **kwargs):
                    frame = await receive(*kinds, **kwargs)
                    if command == "mcp-stdio-call" and frame["kind"] == "ready":
                        async with get_db_session() as db:
                            if outcome == "revoked":
                                await connections.set_connection_function_state(connection_id, "lookup", "disabled", commit=False)
                            else:
                                service = await db.get(Service, service_id)
                                assert service is not None
                                service.mcp_config = {**config, "env": {"MCP_FIXTURE_VALUE": "synthetic rotated"}}
                    return frame

                monkeypatch.setattr(process, "receive", receive_with_policy_change)
                yield process

        monkeypatch.setattr(native_mcp_stdio, "_stdio_process", change_after_handshake)

    async with get_db_session():
        server = await mcp_loader.build_agent_mcp(agent_id, allow_stdio=outcome != "excluded")
    name = f"{service_code}_lookup"
    async with Client(server) as client:
        names = {item.name for item in await client.list_tools()}
        if outcome == "excluded":
            assert name not in names and not trace.exists()
            return
        assert {name, f"{service_code}_inspect"} <= names
        result = await client.call_tool(name, {"code": "SYN-42"}, raise_on_error=False)
        if outcome == "enabled":
            assert not result.is_error and result.content[0].text == "Synthetic label"
        else:
            assert result.is_error
    dispatched = trace.read_text().splitlines().count("lookup")
    assert dispatched == (1 if outcome in {"enabled", "interrupt"} else 0)


@pytest.mark.asyncio
async def test_cancelling_stdio_read_reaps_its_subprocess_group(tmp_path):
    if runtime_binary(RuntimeFeature.MCP_STDIO_TRANSPORT) is None:
        pytest.skip("This image has no Rust MCP stdio runtime")
    trace = tmp_path / "synthetic-stdio-helper"

    def unexpected_sdk():
        pytest.fail("Cancellation must not restart any stdio command")

    async def current():
        return None

    async def resolve(_admission):
        return native_mcp_stdio.NativeStdioCommand(
            sys.executable, (str(Path(__file__).with_name("stdio_fixture.py")), str(trace), "cancel"),
            {"MCP_FIXTURE_VALUE": "synthetic configured"},
        )

    tool = native_mcp_stdio.NativeStdioProxyTool.from_mcp_tool(unexpected_sdk, Tool.model_validate({
        "name": "lookup", "inputSchema": {"type": "object"},
    }))
    tool.bind_native_stdio(resolve)
    token = native_mcp_stdio.stdio_read_admission.set(native_mcp_stdio.StdioReadAdmission("synthetic", "lookup", current))
    try:
        work = asyncio.create_task(tool.run(
            {"code": "SYN-42"},
            SimpleNamespace(request_context=None, input_responses=None, request_state=None),
        ))
    finally:
        native_mcp_stdio.stdio_read_admission.reset(token)
    try:
        async with asyncio.timeout(8):
            pid = None
            while pid is None:
                if trace.is_file():
                    pid = next((int(line.split()[1]) for line in trace.read_text().splitlines()
                                if line.startswith("helper ")), None)
                if pid is None:
                    await asyncio.sleep(0.01)
    finally:
        work.cancel()
        with pytest.raises(asyncio.CancelledError):
            await work

    # An orphan can briefly be a zombie in the test PID namespace. It may
    # await reaping, but neither a live helper nor another invocation survives.
    async with asyncio.timeout(3):
        status = Path(f"/proc/{pid}/stat")
        while status.exists():
            try:
                if status.read_text().rsplit(")", 1)[1].split()[0] in {"Z", "X"}:
                    break
            except FileNotFoundError:
                break
            await asyncio.sleep(0.01)
    assert trace.read_text().splitlines().count("lookup") == 1
