import asyncio
import os
import signal
import sys
from contextlib import asynccontextmanager, suppress
from fcntl import LOCK_EX, LOCK_NB, flock
from http.server import ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from uuid import uuid4

import pytest
from claude_agent_sdk import ProcessError, ResultMessage
from fastmcp import FastMCP
from fastmcp.tools import ToolResult
from loguru import logger
from mcp.types import ToolAnnotations

from app.agent import HarnessExecutionError
from app.harness import claude_runtime
from app.harness.claude_capacity import claude_slot
from app.harness.claude_checkpoint import ClaudeEffectJournal
from app.harness.claude_mcp import ClaudeMcp
from app.harness.claude_workspace import turn_workspace
from app.harness.mcp_toolset import ExecutionEvidenceClient, build_mounted_mcp_client
from app.services import mcp_loader
from app.services.external_authorization import ExternalAuthorizationMiddleware
from core import settings
from scripts.qualify_harness_runtime import ModelService


@pytest.mark.asyncio
@pytest.mark.parametrize("policy", ["unknown", "read", "destructive", "withdrawn"])
async def test_claude_continues_after_a_read_error_but_stops_on_an_unknown_effect(tmp_path, monkeypatch, policy):
    model_requests = []
    tool_calls = []

    class Model(ModelService):
        def message_tool(self, body):
            if not body.get("stream"):
                return None
            model_requests.append(body)
            if len(model_requests) == 1:
                return {"type": "tool_use", "id": "toolu_synthetic", "name": "mcp__galaris__synthetic_lookup",
                        "input": {"value": "synthetic"}}
            return None

    server = FastMCP("synthetic-effect")

    annotations = None if policy == "unknown" else ToolAnnotations(
        readOnlyHint=True, destructiveHint=True if policy == "destructive" else None,
    )

    @server.tool(annotations=annotations)
    def synthetic_lookup(value: str) -> ToolResult:
        tool_calls.append(value)
        return ToolResult(content="Synthetic provider error: resource not found.", is_error=True)

    async def mount_external_service(*_args, **_kwargs):
        return server

    async def authorize():
        pass

    async def authorize_external(*_args, **_kwargs):
        pass

    monkeypatch.setattr(ExternalAuthorizationMiddleware, "_claim", authorize_external)
    server.add_middleware(ExternalAuthorizationMiddleware(
        1, 1, 1, runtime="internal", context_key="synthetic", conversation_only=False,
    ))

    checkpoints = []

    async def save(checkpoint):
        checkpoints.append(checkpoint)

    monkeypatch.setattr(mcp_loader, "build_agent_mcp", mount_external_service)
    mounted = await build_mounted_mcp_client(1, work_id=uuid4(), include_effects=True)
    if policy == "withdrawn":
        # Exercise the live check between the frozen catalog and provider dispatch.
        live_tool = await server.get_tool("synthetic_lookup")
        assert live_tool is not None
        live_tool.annotations = None
    journal = ClaudeEffectJournal(driver_code="claude_embedded", run_id=uuid4(), save=save)
    tools = ClaudeMcp(mounted.client, mounted.definitions, authorize=authorize, tool_limit=3,
                      journal=journal, policies=mounted.effects, durable_tool_budget=True)

    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as gateway:
        worker = Thread(target=gateway.serve_forever, daemon=True)
        worker.start()
        try:
            async with asyncio.timeout(20):
                events = [event async for event in claude_runtime.stream_turn(
                    gateway=f"http://127.0.0.1:{gateway.server_port}", credential="synthetic",
                    model="claude-sonnet-4-6", prompt="Run the synthetic tool.", system_prompt="Synthetic instructions.",
                    workspace_root=tmp_path, tools=tools, max_turns=4, journal=journal,
                )]
        finally:
            gateway.shutdown()
            worker.join()

    assert tool_calls == ([] if policy == "withdrawn" else ["synthetic"])
    read_error = policy in {"read", "withdrawn"}
    assert len(model_requests) == (2 if read_error else 1)
    assert [event.message.tool_name for event in events if event.message is not None and event.message.type == "tool"] == [
        "synthetic_lookup"
    ]
    result = events[-1].result
    assert result is not None
    await journal.finalize(result)
    assert checkpoints[-1].data["tool_calls_used"] == 1
    if read_error:
        assert result.success and result.failure is None
        assert checkpoints[-1].data["effects"] == []
        error = "no longer declared read-only" if policy == "withdrawn" else "Synthetic provider error: resource not found."
        assert error in str(model_requests[-1])
    else:
        assert result.failure is not None
        assert result.failure.code == "effect_unknown" and "synthetic_lookup" in result.failure.message


@pytest.mark.asyncio
async def test_claude_capacity_waits_for_the_process_and_releases_cancelled_waiters(tmp_path, monkeypatch):
    monkeypatch.setattr(settings, "CLAUDE_MAX_PROCESSES", 1)

    async def wait_for_slot():
        async with claude_slot(tmp_path) as slot:
            return slot

    async with claude_slot(tmp_path) as slot:
        with pytest.raises(TimeoutError):
            await asyncio.wait_for(wait_for_slot(), timeout=0.15)
        child_lock = os.open(slot, os.O_RDWR)
        flock(child_lock, LOCK_EX | LOCK_NB)

    try:
        with pytest.raises(TimeoutError):
            await asyncio.wait_for(wait_for_slot(), timeout=0.15)
    finally:
        os.close(child_lock)

    assert await asyncio.wait_for(wait_for_slot(), timeout=1) == slot


@pytest.mark.asyncio
async def test_claude_waits_for_capacity_before_preparing_media_or_workspace(tmp_path, monkeypatch):
    monkeypatch.setattr(settings, "CLAUDE_MAX_PROCESSES", 1)
    slots, workspaces = tmp_path / "slots", tmp_path / "workspaces"
    waiting = asyncio.Event()
    preparations = 0

    @asynccontextmanager
    async def observed_slot():
        waiting.set()
        async with claude_slot(slots) as slot:
            yield slot

    async def prepare_media():
        nonlocal preparations
        preparations += 1
        raise OSError("Synthetic unreadable attachment")

    async def run():
        return [event async for event in claude_runtime.stream_turn(
            gateway="http://127.0.0.1:1", credential="synthetic", model="synthetic",
            prompt="Read the attachment.", system_prompt="Synthetic instructions.",
            workspace_root=workspaces, prepare_media=prepare_media,
        )]

    monkeypatch.setattr(claude_runtime, "claude_slot", observed_slot)
    async with claude_slot(slots):
        queued = asyncio.create_task(run())
        try:
            await asyncio.wait_for(waiting.wait(), timeout=1)
            assert preparations == 0
            assert not list(workspaces.glob("claude-turn-*"))
        finally:
            queued.cancel()
            with suppress(asyncio.CancelledError):
                await queued

    assert preparations == 0
    with pytest.raises(OSError, match="Synthetic unreadable attachment"):
        await asyncio.wait_for(run(), timeout=1)
    assert preparations == 1
    assert not list(workspaces.glob("claude-turn-*"))
    async with asyncio.timeout(1), claude_slot(slots):
        pass


@pytest.mark.asyncio
async def test_claude_workspace_reaps_killed_worker_and_leaves_active_turn_alone(tmp_path):
    root = tmp_path / "workspaces"
    launcher = Path(claude_runtime.__file__).with_name("claude_cli.py")
    worker = await asyncio.create_subprocess_exec(
        sys.executable, "-c", """
import os
import signal
import subprocess
import sys
from pathlib import Path
from app.harness.claude_workspace import turn_workspace

with turn_workspace(Path(sys.argv[1])) as workspace:
    (workspace / "synthetic-transcript").write_text("private test data")
    slot = workspace / "synthetic-slot"
    slot.touch()
    env = {
        "GALARIS_CLAUDE_BINARY": "/usr/bin/sleep",
        "GALARIS_CLAUDE_WORKSPACE": str(workspace),
        "GALARIS_CLAUDE_WORKER_PID": str(os.getpid()),
        "GALARIS_CLAUDE_SLOT": str(slot),
        "GALARIS_CLAUDE_GATEWAY": "http://127.0.0.1:1",
        "GALARIS_CLAUDE_CREDENTIAL": "synthetic",
        "CLAUDE_AGENT_SDK_VERSION": "test",
    }
    cli = subprocess.Popen([sys.executable, sys.argv[2], "60"], env=env)
    print(f"{cli.pid} {workspace}", flush=True)
    signal.pause()
""",
        str(root), str(launcher), stdout=asyncio.subprocess.PIPE,
    )
    cli_pid = None
    try:
        line = await asyncio.wait_for(worker.stdout.readline(), timeout=15)
        pid, name = line.decode().strip().split(" ", 1)
        cli_pid = int(pid)
        abandoned = Path(name)
        process = Path("/proc") / pid
        async with asyncio.timeout(5):
            while True:
                with suppress(FileNotFoundError):
                    if (process / "exe").readlink() == Path("/usr/bin/sleep").resolve():
                        break
                await asyncio.sleep(0.02)

        with turn_workspace(root) as active:
            assert (abandoned / "synthetic-transcript").is_file()
            (active / "synthetic-transcript").write_text("active")
            worker.kill()
            assert await worker.wait() == -signal.SIGKILL
            async with asyncio.timeout(5):
                while True:
                    try:
                        if (process / "stat").read_text().rsplit(") ", 1)[1].startswith("Z"):
                            break
                    except FileNotFoundError:
                        break
                    await asyncio.sleep(0.02)
            cli_pid = None
            with turn_workspace(root):
                assert not abandoned.exists()
                assert (active / "synthetic-transcript").read_text() == "active"
        assert not list(root.iterdir())
    finally:
        if worker.returncode is None:
            worker.kill()
            await worker.wait()
        if cli_pid is not None:
            with suppress(ProcessLookupError):
                os.kill(cli_pid, signal.SIGKILL)


@pytest.mark.asyncio
@pytest.mark.parametrize(("phase", "also_fails_close"), [
    ("connect", False), ("query", False), ("receive", False), ("close", False), ("receive", True),
])
async def test_claude_transport_error_is_correlated_and_excludes_private_output(monkeypatch, tmp_path, phase, also_fails_close):
    secret = "synthetic-key-and-prompt-for-test"

    class Client:
        def __init__(self, options):
            self.options = options

        def fail(self):
            for _ in range(1100):
                self.options.stderr(f"No conversation found for {secret}" + "x" * 4096)
            raise ProcessError(f"CLI launch details {secret}", exit_code=17, stderr=f"synthetic stderr {secret}")

        async def connect(self):
            if phase == "connect":
                self.fail()

        async def disconnect(self):
            if phase == "close":
                self.fail()
            if also_fails_close:
                raise ProcessError(f"CLI shutdown details {secret}", exit_code=23)

        async def query(self, _):
            if phase == "query":
                self.fail()

        async def receive_response(self):
            if phase == "receive":
                self.fail()
            for message in ():
                yield message

    monkeypatch.setattr(claude_runtime, "ClaudeSDKClient", Client)
    records = []
    handler = logger.add(lambda message: records.append(message.record), level="WARNING")
    run_id, attempt_id = uuid4(), uuid4()
    try:
        with pytest.raises(HarnessExecutionError, match="Claude CLI failed") as error:
            async for _ in claude_runtime.stream_turn(
                gateway="http://127.0.0.1:1", credential=secret, model="claude-sonnet-4-6",
                prompt=secret, system_prompt=secret, workspace_root=tmp_path,
                run_id=run_id, attempt_id=attempt_id,
            ):
                pytest.fail("The failing transport unexpectedly returned a result")
    finally:
        logger.remove(handler)

    assert error.value.failure.retry == "reconcile"
    failures = [record for record in records if record["extra"].get("claude_run_id") == str(run_id)]
    assert len(failures) == 1 + also_fails_close
    if also_fails_close:
        assert failures[0]["extra"]["claude_phase"] == "close" and failures[0]["extra"]["claude_exit_code"] == 23
    failure = failures[-1]
    assert failure["extra"] == {
        "claude_run_id": str(run_id), "claude_attempt_id": str(attempt_id), "claude_phase": phase,
        "claude_failure": "ProcessError", "claude_exit_code": 17, "claude_http_status": None,
        "claude_stderr_lines": 1000, "claude_stderr_categories": ["session_missing"],
    }
    assert secret not in str(failures) and secret not in str(error.value)
    assert not list(tmp_path.iterdir())


@pytest.mark.asyncio
@pytest.mark.parametrize("phase", ["receive", "close"])
async def test_claude_preserves_a_terminal_reply_after_transport_failure(monkeypatch, tmp_path, phase):
    class Client:
        def __init__(self, options):
            pass

        async def connect(self):
            pass

        async def query(self, _):
            pass

        async def receive_response(self):
            yield ResultMessage(
                subtype="success", duration_ms=1, duration_api_ms=1, is_error=False, num_turns=1,
                session_id=str(uuid4()), result="Synthetic final reply.",
            )
            if phase == "receive":
                raise ProcessError("Synthetic failure after receipt", exit_code=17)

        async def disconnect(self):
            if phase == "close":
                raise ProcessError("Synthetic disconnect failure", exit_code=17)

    monkeypatch.setattr(claude_runtime, "ClaudeSDKClient", Client)
    events = [event async for event in claude_runtime.stream_turn(
        gateway="http://127.0.0.1:1", credential="synthetic", model="claude-sonnet-4-6",
        prompt="Synthetic request", system_prompt="", workspace_root=tmp_path, conversation=True,
    )]
    [result] = [event.result for event in events if event.result is not None]
    assert result.success and result.result == "Synthetic final reply."
    assert not list(tmp_path.iterdir())
