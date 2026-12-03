"""Host callbacks for the native Claude Task transport. No SDK turn client."""

import asyncio
import json
from collections.abc import AsyncGenerator, AsyncIterable
from contextlib import asynccontextmanager, suppress
from dataclasses import dataclass
from importlib.metadata import version
from pathlib import Path
from typing import Any, cast

from claude_agent_sdk import ProcessError
from claude_agent_sdk._internal.sdk_mcp_bridge import SdkMcpBridge
from claude_agent_sdk.types import HookInput

from .claude_diagnostics import ClaudeDiagnostics
from .claude_mcp import ClaudeMcp


TASK_CLAUDE_TRANSPORT = Path("/opt/galaris/galaris-claude-task")
_FRAME_LIMIT = 2 * 1024 * 1024
_CONTROL_TIMEOUT = 60


@dataclass(frozen=True)
class NativeStream:
    event: dict[str, Any]
    session_id: str


@dataclass(frozen=True)
class NativeResult:
    is_error: bool
    session_id: str
    result: str | None
    stop_reason: str | None
    terminal_reason: str | None
    api_error_status: int | None


class NativeTaskClient:
    def __init__(self, process: asyncio.subprocess.Process, tools: ClaudeMcp | None) -> None:
        self._process = process
        self._write_lock = asyncio.Lock()
        self._callbacks: dict[str, asyncio.Task[None]] = {}
        self._interrupt_result: asyncio.Future[bool] | None = None
        self._pre_tool = tools.hook().hooks[0] if tools is not None else None
        self._tool_failure = tools.failure_hook(self.interrupt).hooks[0] if tools is not None else None
        # Keep the existing MCP library session and dispatch semantics. The
        # Rust process owns the control channel, not the Service permission.
        self._mcp = SdkMcpBridge("galaris", tools.mcp_server()) if tools is not None else None

    async def _send(self, payload: dict[str, Any], *, body: str | list[dict[str, Any]] | dict[str, Any] | None = None) -> None:
        assert self._process.stdin is not None
        data = json.dumps(body, ensure_ascii=False).encode() if body is not None else None
        if data is not None:
            payload = {**payload, "bytes": len(data)}
        async with self._write_lock:
            try:
                self._process.stdin.write(json.dumps(payload, ensure_ascii=False).encode() + b"\n")
                if data is not None:
                    self._process.stdin.write(data)
                await self._process.stdin.drain()
            except (OSError, ValueError):
                raise ProcessError("Claude Task transport stopped accepting input") from None

    async def _read(self) -> dict[str, Any]:
        assert self._process.stdout is not None
        try:
            line = await self._process.stdout.readline()
            if line:
                frame: object = json.loads(line)
                if isinstance(frame, dict):
                    return cast(dict[str, Any], frame)
                raise ValueError("Invalid frame")
        except (OSError, ValueError):
            raise ProcessError("Invalid Claude Task transport frame") from None
        raise ProcessError("Claude Task transport closed", exit_code=await self._process.wait())

    async def connect(self, configuration: dict[str, Any]) -> None:
        try:
            async with asyncio.timeout(_CONTROL_TIMEOUT + 1):
                await self._send(configuration)
                while True:
                    frame = await self._read()
                    if frame.get("type") == "ready":
                        return
                    self._dispatch(frame)
        except TimeoutError:
            raise ProcessError("Claude Task transport initialization timed out") from None

    async def query(self, prompt: str | AsyncIterable[dict[str, Any]]) -> None:
        if isinstance(prompt, str):
            content: str | list[dict[str, Any]] = prompt
        else:
            [message] = [message async for message in prompt]
            content = message["message"]["content"]
        await self._send({"type": "prompt"}, body=content)

    async def interrupt(self) -> None:
        if self._interrupt_result is None:
            self._interrupt_result = asyncio.get_running_loop().create_future()
            await self._send({"type": "interrupt"})
        try:
            if not await asyncio.wait_for(asyncio.shield(self._interrupt_result), _CONTROL_TIMEOUT):
                raise ProcessError("Claude rejected the Task interrupt")
        except TimeoutError:
            raise ProcessError("Claude Task interrupt timed out") from None

    def _dispatch(self, frame: dict[str, Any]) -> None:
        frame_type: object = frame.get("type")
        identifier: object = frame.get("id")
        if frame_type == "interrupted" and self._interrupt_result is not None:
            if not self._interrupt_result.done():
                self._interrupt_result.set_result(frame.get("ok") is True)
            return
        if isinstance(identifier, str) and frame_type in ("hook", "mcp"):
            task = asyncio.create_task(self._respond(identifier, frame))
            self._callbacks[identifier] = task
            task.add_done_callback(lambda completed: self._callback_done(identifier, completed))
        elif isinstance(identifier, str) and frame_type == "cancel":
            task = self._callbacks.get(identifier)
            if task is not None:
                task.cancel()
        else:
            raise ProcessError("Unexpected Claude Task transport control")

    def _callback_done(self, identifier: str, task: asyncio.Task[None]) -> None:
        if self._callbacks.get(identifier) is task:
            self._callbacks.pop(identifier)
        if not task.cancelled() and task.exception() is not None and self._process.returncode is None:
            # A failed write cannot be retried without another correlation
            # decision. Stop so the Task journal can reconcile the effect.
            with suppress(ProcessLookupError):
                self._process.kill()

    async def _respond(self, identifier: str, frame: dict[str, Any]) -> None:
        body: dict[str, Any] | None = None
        try:
            if frame["type"] == "mcp" and self._mcp is not None and isinstance(frame["message"], dict):
                message = cast(dict[str, Any], frame["message"])
                try:
                    response = await self._mcp.handle(message)
                except Exception:
                    response = {"jsonrpc": "2.0", "id": message.get("id"),
                                "error": {"code": -32603, "message": "Galaris MCP callback failed."}}
                body = {"mcp_response": response if response is not None else {"jsonrpc": "2.0", "result": {}}}
            elif frame["type"] == "hook" and isinstance(frame["input"], dict):
                hook, event = frame["hook"], cast(HookInput, frame["input"])
                callback = (
                    self._pre_tool if hook == "galaris-pre-tool" and event.get("hook_event_name") == "PreToolUse" else
                    self._tool_failure if hook == "galaris-tool-failure" and event.get("hook_event_name") == "PostToolUseFailure" else
                    None
                )
                if callback is not None:
                    call_id: object = frame.get("tool_use_id")
                    result = await callback(event, call_id if isinstance(call_id, str) else None, {"signal": None})
                    body = {{"async_": "async", "continue_": "continue"}.get(key, key): value for key, value in result.items()}
        except Exception:
            # The pinned CLI applies onFailure=block. Never send exception
            # details (the hook may have handled private arguments or receipts).
            body = None
        await self._send({"type": "reply", "id": identifier}, body=body)

    async def receive_response(self) -> AsyncGenerator[NativeStream | NativeResult, None]:
        def optional_text(frame: dict[str, Any], key: str) -> str | None:
            value: object = frame.get(key)
            return value if isinstance(value, str) else None

        while True:
            frame = await self._read()
            kind: object = frame.get("type")
            if kind not in ("stream_event", "result"):
                self._dispatch(frame)
                continue
            session = optional_text(frame, "session_id")
            if not session:
                raise ProcessError("Claude Task event did not identify its session")
            if kind == "stream_event":
                event: object = frame.get("event")
                if not isinstance(event, dict):
                    raise ProcessError("Invalid Claude Task stream event")
                yield NativeStream(cast(dict[str, Any], event), session)
                continue
            is_error: object = frame.get("is_error")
            if not isinstance(is_error, bool):
                raise ProcessError("Invalid Claude Task terminal event")
            status: object = frame.get("api_error_status")
            yield NativeResult(is_error, session, optional_text(frame, "result"), optional_text(frame, "stop_reason"),
                               optional_text(frame, "terminal_reason"), status if type(status) is int else None)
            return

    async def close(self, *, abort: bool) -> None:
        callbacks = tuple(self._callbacks.values())
        for callback in callbacks:
            callback.cancel()
        assert self._process.stdin is not None
        if abort and self._process.returncode is None:
            with suppress(ProcessError, TimeoutError):
                async with asyncio.timeout(1):
                    await self._send({"type": "abort"})
        self._process.stdin.close()
        try:
            try:
                await asyncio.wait_for(self._process.wait(), timeout=6)
            except TimeoutError:
                with suppress(ProcessLookupError):
                    self._process.kill()
                await self._process.wait()
        finally:
            await asyncio.gather(*callbacks, return_exceptions=True)
            if self._mcp is not None:
                await self._mcp.aclose()


async def _stderr(process: asyncio.subprocess.Process, diagnostics: ClaudeDiagnostics) -> None:
    assert process.stderr is not None
    while chunk := await process.stderr.read(4096):
        for line in chunk.decode(errors="replace").splitlines():
            diagnostics.stderr(line)


@asynccontextmanager
async def native_task_client(
    *, environment: dict[str, str], model: str, prompt_file: Path, max_turns: int, resume: str | None,
    tools: ClaudeMcp | None, diagnostics: ClaudeDiagnostics,
) -> AsyncGenerator[NativeTaskClient, None]:
    with diagnostics.protect():
        try:
            process = await asyncio.create_subprocess_exec(
                str(TASK_CLAUDE_TRANSPORT), "--galaris-turn-v1",
                env={**environment, "CLAUDE_AGENT_SDK_VERSION": version("claude-agent-sdk")},
                stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
                limit=_FRAME_LIMIT,
            )
        except OSError:
            raise ProcessError("Could not start the native Claude Task transport") from None
        stderr = asyncio.create_task(_stderr(process, diagnostics))
        client = NativeTaskClient(process, tools)
        abort = True
        try:
            await client.connect({
                "model": model, "system_prompt_file": str(prompt_file), "max_turns": max_turns, "resume": resume,
                "governed_tools": tools is not None, "allowed_tools": tools.allowed_tools if tools else [],
            })
            yield client
            abort = False
        finally:
            try:
                await client.close(abort=abort)
            finally:
                await stderr
