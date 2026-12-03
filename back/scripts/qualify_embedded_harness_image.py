"""Verify embedded inference and managed task routing in an isolated backend image."""

from __future__ import annotations

import asyncio
from contextlib import asynccontextmanager
from dataclasses import dataclass, field
from hashlib import sha256
from importlib.metadata import version
import json
import os
from pathlib import Path
import platform
import signal
import socket
import sys
from time import monotonic
from typing import TYPE_CHECKING, Any, AsyncGenerator, AsyncIterator, Literal, cast
from uuid import UUID, uuid4

import claude_agent_sdk
import httpx
from fastapi import FastAPI, Request
from fastapi.responses import JSONResponse, StreamingResponse
from loguru import logger
from sqlalchemy import select
from starlette.types import ASGIApp
import uvicorn

from scripts.benchmark_embedded_harnesses import poll

if TYPE_CHECKING:
    from loguru import Message as LogMessage

ACTIVE_INPUTS = ("SYNTHETIC-FROZEN-A", "SYNTHETIC-FROZEN-B")
AFTER_ROLLBACK = "SYNTHETIC-ROLLBACK-CHAT"
TASK_INPUT = "SYNTHETIC-CLAUDE-TASK"
INTERNAL_CHAT_INPUT = "SYNTHETIC-PYDANTIC-CHAT"
INTERNAL_TASK_INPUT = "SYNTHETIC-PYDANTIC-TASK"
MANAGED_PROVIDERS = ("codex", "deepseek_harness")
MANAGED_CHATS = {provider: f"SYNTHETIC-MANAGED-CHAT-{provider}" for provider in MANAGED_PROVIDERS}
MANAGED_TASKS = {provider: f"SYNTHETIC-MANAGED-TASK-{provider}" for provider in MANAGED_PROVIDERS}
INPUTS = (*ACTIVE_INPUTS, AFTER_ROLLBACK, TASK_INPUT, INTERNAL_CHAT_INPUT, INTERNAL_TASK_INPUT, *MANAGED_CHATS.values())
LINKED_TASK_INPUTS = {driver: f"SYNTHETIC-LINKED-{driver}-INPUT"
                      for driver in ("internal", "claude_embedded", *MANAGED_PROVIDERS)}
TOOL_TASK_INPUTS = {driver: f"SYNTHETIC-TOOL-MISSION-{driver}-INPUT" for driver in LINKED_TASK_INPUTS}
REVIEW_TASK_INPUTS = {decision: {driver: f"SYNTHETIC-TASK-{decision}-{driver}-INPUT"
                               for driver in ("internal", "claude_embedded")} for decision in ("approved", "denied")}
ANSWER = "Synthetic embedded harness image verified."
DEEP_LITERAL = "/help"
DEEP_REPLY = "Synthetic recovered Deep reply."
DEEP_FOLLOWUP = "SYNTHETIC-DEEP-FOLLOWUP"
LATE_OVERLOAD = "SYNTHETIC-LATE-OVERLOAD"
LOAD_CANCEL = "SYNTHETIC-LOAD-DEEP-CANCEL-INPUT"
TASK_CANCEL = "SYNTHETIC-CANCEL-RUN-CLAUDE"
CRASH_STREAM = "SYNTHETIC-DEEP-STREAM-DURING-CRASH"
CRASH_TASK = "SYNTHETIC-TASK-DOCUMENT-DURING-CRASH"
CRASH_DOCUMENT = "Synthetic document before worker crash"
CRASH_CONTENT = "<p>Synthetic inventory: 42 items.</p>"
TASK_ACKNOWLEDGEMENT = "The qualification task was submitted."
TASK_DECLINED = "The qualification task was declined."


@dataclass(frozen=True, slots=True)
class Receipt:
    prompt_marker: str
    identifier: str
    purpose: str | None = None
    started: float = field(default_factory=monotonic)


@dataclass(slots=True)
class BlockedStream:
    ready: asyncio.Event = field(default_factory=asyncio.Event)
    disconnected: asyncio.Event = field(default_factory=asyncio.Event)


@dataclass(frozen=True, slots=True)
class ManagedRun:
    provider: str
    task_id: str
    agent_id: int


@asynccontextmanager
async def server(app: ASGIApp, port: int = 0, *, lifespan: Literal["on", "off"] = "off",
                 bind: str = "127.0.0.1") -> AsyncGenerator[str]:
    with socket.socket() as listener:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind((bind, port))
        address = f"http://127.0.0.1:{listener.getsockname()[1]}"
        config = uvicorn.Config(app, lifespan=lifespan, log_level="warning", access_log=False)
        uvicorn_server = uvicorn.Server(config)
        worker = asyncio.create_task(uvicorn_server.serve(sockets=[listener]))
        try:
            async with asyncio.timeout(75):
                while not uvicorn_server.started:
                    if worker.done():
                        await worker
                        raise RuntimeError("Qualification server stopped during startup")
                    await asyncio.sleep(0.05)
            yield address
        finally:
            uvicorn_server.should_exit = True
            await worker


def provider_app(receipts: list[Receipt], release: asyncio.Event, load_inputs: frozenset[str],
                 blocked_streams: dict[str, BlockedStream],
                 managed_runs: dict[str, ManagedRun], *, real_managed: bool) -> FastAPI:
    provider = FastAPI()
    linked_inputs = frozenset(LINKED_TASK_INPUTS.values())
    tool_inputs = frozenset(TOOL_TASK_INPUTS.values())
    review_inputs = frozenset(marker for cases in REVIEW_TASK_INPUTS.values() for marker in cases.values())
    agent_tool_inputs = tool_inputs | review_inputs
    direct_managed_inputs = frozenset(MANAGED_TASKS.values()) if real_managed else frozenset[str]()

    def managed_markers(code: str) -> tuple[str, ...]:
        return MANAGED_TASKS[code], LINKED_TASK_INPUTS[code], TOOL_TASK_INPUTS[code]

    def managed_answer(code: str) -> str:
        return f"Ran in {code}."

    @provider.post("/v1/chat/completions", response_model=None)
    async def complete(request: Request) -> JSONResponse | StreamingResponse:
        body: dict[str, Any] = await request.json()
        prompt = json.dumps(body["messages"])
        matches = [marker for marker in REVIEW_TASK_INPUTS["denied"].values() if marker in prompt]
        if not matches:
            matches = [marker for marker in REVIEW_TASK_INPUTS["approved"].values() if marker in prompt]
        if not matches:
            matches = [marker for marker in tool_inputs if marker in prompt]
        if not matches:
            matches = [marker for marker in linked_inputs if marker in prompt]
        if not matches:
            matches = [marker for marker in (*INPUTS, *load_inputs, *direct_managed_inputs) if marker in prompt]
        if not matches:
            if DEEP_FOLLOWUP in prompt:
                assert any(message["role"] == "user" and DEEP_FOLLOWUP in json.dumps(message["content"])
                           for message in body["messages"])
                matches = [DEEP_FOLLOWUP]
            else:
                matches = [marker for marker in (DEEP_LITERAL, LATE_OVERLOAD, TASK_CANCEL, CRASH_STREAM, CRASH_TASK) if marker in prompt]
        if len(matches) != 1 or (not real_managed and not body.get("stream")):
            raise ValueError(f"Unexpected provider request: markers={matches}, streaming={body.get('stream')}")
        marker = matches[0]
        purpose = None
        delta: dict[str, Any] = {"role": "assistant", "content": ANSWER}
        if marker == DEEP_LITERAL:
            delta["content"] = DEEP_REPLY
        finish_reason = "stop"
        if marker == CRASH_TASK:
            if any(item.prompt_marker == CRASH_TASK for item in receipts):
                from app.document import Document
                from core.database import get_db_session

                async with get_db_session() as db:
                    [document_id] = (await db.scalars(select(Document.id).where(Document.title == CRASH_DOCUMENT))).all()
                assert f"document://{document_id}" in prompt, "The replacement must receive the original document URI"
            else:
                [name] = [tool["function"]["name"] for tool in body["tools"]
                          if tool["function"]["name"].endswith("__file_create")]
                delta = {"role": "assistant", "tool_calls": [{"index": 0, "id": "call_synthetic_crash",
                         "type": "function", "function": {"name": name, "arguments": json.dumps({
                             "path": "document://", "name": CRASH_DOCUMENT, "content": CRASH_CONTENT,
                         })}}]}
                finish_reason = "tool_calls"
        if marker in linked_inputs or marker in agent_tool_inputs:
            functions: dict[str, dict[str, Any]] = {tool["function"]["name"]: tool["function"] for tool in body.get("tools", [])}
            objective_tool = next((name for name, tool in functions.items()
                                   if {"label", "objective", "write_targets"} <= set(tool["parameters"].get("properties", {}))), None)
            dispatch_tool = next((name for name, tool in functions.items()
                                  if {"route", "effort", "organization"} <= set(tool["parameters"].get("properties", {}))), None)
            name: str | None = None
            arguments: dict[str, object] = {}
            if objective_tool:
                purpose = "conversation.task_objective"
                name, arguments = objective_tool, {
                    "label": marker, "objective": f"<p>Return the qualification result for {marker}.</p>",
                    "write_targets": [],
                }
            elif dispatch_tool:
                purpose = "agent.dispatch"
                name, arguments = dispatch_tool, {"route": "EXEC", "effort": "standard", "organization": "direct", "language": "en"}
            elif marker in agent_tool_inputs and "Answer only the current admitted human message" in prompt:
                purpose = "conversation.text"
                resumed_authorization = "Galaris has resolved the earlier tool authorization" in prompt
                has_tool_result = (any(message["role"] == "tool" for message in body["messages"])
                                   or resumed_authorization)
                if not has_tool_result:
                    [name] = [name for name in functions if name == "task_run" or name.endswith("__task_run")]
                    arguments = {"label": marker, "objective": f"<p>Return the qualification result for {marker}.</p>",
                                 "mode": "exec", "disposition": "CREATE_NEW"}
                else:
                    if marker in review_inputs and "mcp__galaris__task_run" in functions and not resumed_authorization:
                        delta["content"] = "Waiting for the qualification decision."
                    else:
                        delta["content"] = (TASK_DECLINED if marker in REVIEW_TASK_INPUTS["denied"].values()
                                            else TASK_ACKNOWLEDGEMENT)
            else:
                purpose = "agent.exec"
                delta["content"] = (managed_answer("deepseek_harness") if real_managed and
                                    marker == TOOL_TASK_INPUTS["deepseek_harness"] else f"Qualification result for {marker}.")
            if name is not None:
                delta = {"role": "assistant", "tool_calls": [{"index": 0, "id": f"call_{uuid4().hex}",
                         "type": "function", "function": {"name": name, "arguments": json.dumps(arguments)}}]}
                finish_reason = "tool_calls"
        if real_managed and marker in managed_markers("deepseek_harness") and purpose in (None, "agent.exec"):
            purpose = "agent.exec"
            delta["content"] = managed_answer("deepseek_harness")
        receipt = Receipt(marker, f"chatcmpl-qualification-{uuid4().hex}", purpose)
        receipts.append(receipt)
        headers = {"x-request-id": receipt.identifier}
        usage = {"prompt_tokens": 11, "completion_tokens": 5, "total_tokens": 16}
        if not body.get("stream"):
            return JSONResponse({"id": receipt.identifier, "object": "chat.completion", "created": 1,
                                 "model": body["model"], "usage": usage, "choices": [
                                 {"index": 0, "message": delta, "finish_reason": finish_reason}]}, headers=headers)

        async def stream() -> AsyncIterator[str]:
            if receipt.prompt_marker in ACTIVE_INPUTS:
                await release.wait()
            if receipt.prompt_marker in load_inputs:
                await asyncio.sleep(0.75)
            for chunk_delta, reason in ((delta, None), ({}, finish_reason)):
                chunk: dict[str, object] = {
                    "id": receipt.identifier, "object": "chat.completion.chunk", "created": 1, "model": body["model"],
                    "choices": [{"index": 0, "delta": chunk_delta, "finish_reason": reason}],
                }
                if reason:
                    chunk["usage"] = usage
                yield f"data: {json.dumps(chunk)}\n\n"
                if blocked := blocked_streams.get(receipt.prompt_marker):
                    blocked.ready.set()
                    try:
                        await asyncio.Future()
                    finally:
                        blocked.disconnected.set()
                if receipt.prompt_marker == LATE_OVERLOAD:
                    yield 'data: {"error":{"code":529,"message":"Synthetic private detail"}}\n\n'
                    return
            yield "data: [DONE]\n\n"

        return StreamingResponse(stream(), media_type="text/event-stream", headers=headers)

    @provider.post("/v1/responses", response_model=None)
    async def complete_responses(request: Request) -> JSONResponse | StreamingResponse:
        body: dict[str, Any] = await request.json()
        assert real_managed
        prompt = json.dumps(body["input"])
        [marker] = [token for token in managed_markers("codex") if token in prompt]
        receipt = Receipt(marker, f"resp_qualification_{uuid4().hex}", "agent.exec")
        receipts.append(receipt)
        headers = {"x-request-id": receipt.identifier}
        answer = managed_answer("codex")
        part: dict[str, object] = {"type": "output_text", "text": answer, "annotations": []}
        item: dict[str, object] = {"id": f"msg_{uuid4().hex}", "type": "message", "status": "completed",
                                  "role": "assistant", "content": [part]}
        response: dict[str, object] = {"id": receipt.identifier, "object": "response", "created_at": 1,
                                      "status": "completed", "model": body["model"], "output": [item],
                                      "usage": {"input_tokens": 11, "output_tokens": 5, "total_tokens": 16}}
        if not body.get("stream"):
            return JSONResponse(response, headers=headers)

        async def stream() -> AsyncIterator[str]:
            part_ref = {"item_id": item["id"], "output_index": 0, "content_index": 0}
            events: list[tuple[str, dict[str, object]]] = [
                ("response.created", {"response": {**response, "status": "in_progress", "output": []}}),
                ("response.output_item.added", {"output_index": 0, "item": {**item, "status": "in_progress", "content": []}}),
                ("response.content_part.added", {**part_ref, "part": {**part, "text": ""}}),
                ("response.output_text.delta", {**part_ref, "delta": answer}),
                ("response.output_text.done", {**part_ref, "text": answer}),
                ("response.content_part.done", {**part_ref, "part": part}),
                ("response.output_item.done", {"output_index": 0, "item": item}),
                ("response.completed", {"response": response}),
            ]
            for index, (kind, payload) in enumerate(events):
                frame = {"type": kind, "sequence_number": index, **payload}
                yield f"event: {kind}\ndata: {json.dumps(frame)}\n\n"

        return StreamingResponse(stream(), media_type="text/event-stream", headers=headers)

    @provider.get("/managed/{code}/galaris/capabilities")
    async def capabilities(code: str) -> dict[str, str | bool]:
        assert code in MANAGED_PROVIDERS
        return {"authorization_protocol": "galaris.runtime-authorization/v1", "resumable_runs": True,
                "run_scoped_llm": True}

    @provider.post("/managed/{code}/galaris/runs")
    async def start_managed(code: str, request: Request) -> dict[str, str]:
        body: dict[str, Any] = await request.json()
        prompt = json.dumps(body["messages"])
        assert sum(marker in prompt for marker in managed_markers(code)) == 1
        assert body["model"] == f"synthetic-{code}"
        actor = sha256(request.headers["x-galaris-run-context"].encode()).hexdigest()
        assert actor not in managed_runs
        managed_runs[actor] = ManagedRun(code, request.headers["x-galaris-task-id"],
                                         int(request.headers["x-galaris-agent-id"]))
        return {"runtime_run_id": actor}

    @provider.get("/managed/{code}/galaris/runs/{actor}")
    async def read_managed(code: str, actor: str, request: Request) -> dict[str, str | bool]:
        assert actor == sha256(request.headers["x-galaris-run-context"].encode()).hexdigest()
        run = managed_runs[actor]
        assert run.provider == code and run.task_id == request.headers["x-galaris-task-id"]
        return {"status": "completed", "stopped": True, "success": True, "result": managed_answer(code)}

    return provider


async def seed(model_url: str) -> tuple[int, int, str]:
    from app.agent import Agent, Title
    from app.connection import Connection
    from app.llm.profile_models import LlmProfile
    from app.llm.provider_models import LLM, LLMProvider
    from app.services import ServiceModel
    from core.authorize import Assignment, Role
    from core.database import get_db_session
    from core.params import Params, params_service
    from core.user.auth_service import create_access_token_for_user
    from core.user.models import User

    async with get_db_session() as db:
        if await db.scalar(select(User.id).limit(1)) is not None:
            raise RuntimeError("The image qualification requires an empty disposable database")
        await params_service.load_params()
        # This provider fixture only serves the interactive execution paths.
        assert await params_service.set(Params.DREAM_ENABLED, "false")
        owner = User(email="embedded-image@example.test", hashed_password="unused")
        provider = LLMProvider(name="Embedded image fixture", base_url=f"{model_url}/v1",
                               provider_type="openai_compatible", is_active=True, max_concurrent_calls=4)
        db.add_all([owner, provider])
        await db.flush()
        role = await db.scalar(select(Role).where(Role.code == "admin"))
        title = await db.scalar(select(Title.id).limit(1))
        chat = await db.scalar(select(ServiceModel).where(ServiceModel.code == "chat"))
        assert role is not None and title is not None and chat is not None
        model = LLM(llm_provider_id=provider.id, provider=provider, code="embedded-image-model",
                    label="Embedded image fixture", llm_name="synthetic", cost_per_input_token=2, cost_per_output_token=4)
        db.add_all([model, Assignment(user_id=owner.id, role_id=role.id, is_default=True)])
        await db.flush()
        profile = LlmProfile(label="Embedded image fixture", text_low_llm_id=model.id, text_standard_llm_id=model.id)
        db.add(profile)
        await db.flush()
        agent = Agent(user_id=owner.id, title_id=title, code="embedded-image-agent", first_name="Synthetic",
                      last_name="Qualification", profile_id=profile.id, agent_driver="claude_embedded")
        db.add(agent)
        await db.flush()
        db.add(Connection(service_id=chat.id, agent_id=agent.id, active=True))
        token = await create_access_token_for_user(owner, db, role_id=role.id)
        return agent.id, model.id, token


async def seed_comparison_agents(owner_agent: int, url: str, *, real_managed: bool) -> dict[str, int]:
    from app.agent import Agent, agent_skill_revision
    from app.connection import Connection
    from app.harnesses.models import AgentHarness
    from app.mcp import AgentMcpToken, mcp_token_service
    from app.services import ServiceModel
    from core.database import get_db_session
    from core.util.encryption import encrypt_value
    from core.util.token_hash import hash_token

    agents: dict[str, int] = {}
    async with get_db_session() as db:
        reference = await db.get(Agent, owner_agent)
        service_id = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "chat"))
        assert reference is not None and service_id is not None
        for provider in ("internal", *MANAGED_PROVIDERS):
            agent = Agent(user_id=reference.user_id, title_id=reference.title_id, profile_id=reference.profile_id,
                          code=f"synthetic-{provider}", first_name="Synthetic", last_name=provider,
                          agent_driver="internal" if provider == "internal" else "openai_messages")
            db.add(agent)
            await db.flush()
            db.add(Connection(service_id=service_id, agent_id=agent.id, active=True))
            agents[provider] = agent.id
            if provider == "internal":
                continue
            skill_revision = await agent_skill_revision(agent.id)
            base_url, runtime_model = f"{url}/managed/{provider}", f"synthetic-{provider}"
            runtime_token = None
            if real_managed:
                port = 8787 if provider == "codex" else 8080
                base_url, runtime_model = f"http://qualification-{provider}:{port}/v1", "embedded-image-model"
                runtime_token = encrypt_value(f"qualification-api-{provider}")
                mcp_token = f"mcp_qualification_{provider}"
                db.add(AgentMcpToken(agent_id=agent.id, label="Qualification", hidden=True,
                                    token_encrypted=encrypt_value(mcp_token), token_hash=hash_token(mcp_token)))
            db.add(AgentHarness(agent_id=agent.id, provider_code=provider, lifecycle_status="ready",
                                runtime_base_url=base_url, runtime_model=runtime_model, runtime_token_encrypted=runtime_token,
                                provider_metadata={"galaris_extensions": True, "run_scoped_llm": True,
                                                   "skill_revision": skill_revision}))
    if not real_managed:
        async with get_db_session():
            for provider in MANAGED_PROVIDERS:
                await mcp_token_service.ensure_system_token(agents[provider])
    return agents


async def exercise(origin: str, agent: int, model: int, token: str, receipts: list[Receipt],
                   release: asyncio.Event, comparison_agents: dict[str, int],
                   managed_runs: dict[str, ManagedRun], *, real_managed: bool,
                   ) -> tuple[list[dict[str, str]], dict[str, str], dict[str, dict[str, str]]]:
    from app.connection import Connection
    from app.connection.connection_service import set_connection_function_state
    from app.connection.models import ConnectionFunctionState
    from app.conversation import ConversationRoundAttempt, ConversationTaskLink
    from app.services import ServiceModel
    from app.services.authorization_models import ActionAuthorization
    from app.task import Task
    from core.database import get_db_session
    from core.params import Params

    async with httpx.AsyncClient(base_url=origin, timeout=15, trust_env=False, headers={
        "Authorization": f"Bearer {token}", "X-Editorial-Profile-Version": "1",
    }) as client:
        async def request(method: str, path: str, **kwargs: Any) -> Any:
            response = await client.request(method, path, **kwargs)
            response.raise_for_status()
            return response.json()

        async def submit(marker: str, agent_id: int = agent, *, text: str | None = None) -> str:
            room = (await request("POST", "/api/chat/rooms", json={"label": marker, "agent_id": agent_id}))["id"]
            message = (await request("POST", f"/api/chat/rooms/{room}/messages", json={
                "text": text or marker, "client_message_id": str(uuid4()), "language": "en",
            }))["id"]

            async def admit() -> str | None:
                activity = await request("GET", f"/api/chat/rooms/{room}/activity")
                return next((str(item["id"]) for item in activity["items"] if message in item["message_ids"]), None)

            return await poll(admit, timeout=20)

        async def terminal(path: str, success: str) -> dict[str, Any]:
            async def completed() -> dict[str, Any] | None:
                row: dict[str, Any] = await request("GET", path)
                if row["status"] in {"ERROR", "ERROR_RESOLVED", "FAILED", "CANCELLED", "INTERRUPTED", "SUPERSEDED"}:
                    execution: dict[str, Any] = row.get("execution_result") or {}
                    failure: dict[str, Any] = execution.get("failure") or {}
                    detail = failure.get("message") or row.get("last_error") or execution.get("result")
                    raise RuntimeError(f"{path} failed with status {row['status']} and code {failure.get('code')}: {detail}")
                return row if row["status"] == success else None

            return await poll(completed, timeout=45)

        async def managed_call(code: str, task_id: str, agent_id: int, metadata: dict[str, Any],
                               round_id: str | None = None) -> dict[str, Any] | None:
            calls = await request("GET", "/api/llm-calls", params={"task_id": task_id})
            execution_calls = [call for call in calls if call["purpose"] == "agent.exec"]
            if not real_managed:
                assert managed_runs[metadata["runtime_run_id"]] == ManagedRun(code, task_id, agent_id)
                assert not execution_calls
                return None
            [call] = execution_calls
            assert metadata["runtime_run_id"] and metadata["attempt_id"]
            assert call["task_id"] == task_id and call["agent_id"] == agent_id and call["llm_id"] == model
            assert call["agent_run_id"] == metadata["run_id"] and call["task_attempt_id"] == metadata["attempt_id"]
            assert call["purpose"] == "agent.exec" and call["status"] == "completed" and call["total_tokens"] == 16
            assert call["conversation_round_id"] == round_id, (code, task_id, call["conversation_round_id"], round_id)
            return call

        old = await asyncio.gather(*(submit(marker) for marker in ACTIVE_INPUTS))
        try:
            async with asyncio.timeout(35):
                while {item.prompt_marker for item in receipts} != set(ACTIVE_INPUTS):
                    await asyncio.sleep(0.05)
            await request("PUT", f"/api/harnesses/agents/{agent}", json={"driver_code": "internal"})
            new = await submit(AFTER_ROLLBACK)
            await request("PUT", f"/api/harnesses/agents/{agent}", json={"driver_code": "claude_embedded"})
        finally:
            release.set()

        async def submit_task(marker: str, agent_id: int) -> str:
            task_id: str = (await request("POST", "/api/tasks", json={
                "agent_id": agent_id, "label": marker, "objective": f"<p>{marker}</p>",
                "forced_route": "EXEC", "forced_effort": "standard",
            }))["id"]
            await request("POST", f"/api/tasks/{task_id}/run")
            return task_id

        task = await submit_task(TASK_INPUT, agent)
        expected = [*zip(ACTIVE_INPUTS, old, ("internal", "internal"), strict=True),
                    (AFTER_ROLLBACK, new, "internal"), (TASK_INPUT, task, "claude_embedded")]
        internal_agent = comparison_agents["internal"]
        owners = {INTERNAL_CHAT_INPUT: internal_agent, INTERNAL_TASK_INPUT: internal_agent}
        managed_tasks: dict[str, str] = {}
        journal: list[dict[str, str]] = []
        expected.extend(((INTERNAL_CHAT_INPUT, await submit(INTERNAL_CHAT_INPUT, internal_agent), "internal"),
                         (INTERNAL_TASK_INPUT, await submit_task(INTERNAL_TASK_INPUT, internal_agent), "internal")))
        for provider, enable in (("codex", Params.HARNESS_CODEX_ENABLED), ("deepseek_harness", Params.HARNESS_DEEPSEEK_ENABLED)):
            await request("PUT", f"/api/params/{enable}", json={"value": "true"})
            agent_id = comparison_agents[provider]
            marker = MANAGED_CHATS[provider]
            expected.append((marker, await submit(marker, agent_id), "internal"))
            owners[marker] = agent_id
            task_id = await submit_task(MANAGED_TASKS[provider], agent_id)
            row = await terminal(f"/api/tasks/{task_id}", "SUCCESS")
            execution: dict[str, Any] = row["execution_result"]
            metadata: dict[str, Any] = execution["metadata"]
            assert metadata["driver_code"] == "openai_messages" and metadata["agent_id"] == agent_id
            assert execution["result"] == f"Ran in {provider}."
            if call := await managed_call(provider, task_id, agent_id, metadata):
                marker = MANAGED_TASKS[provider]
                [receipt] = [item for item in receipts if item.prompt_marker == marker and item.purpose == "agent.exec"]
                assert call["upstream_request_id"] == receipt.identifier
                journal.append({"marker": marker, "driver": provider, "operation": task_id, "call": call["id"],
                                "purpose": call["purpose"], "upstream_request_id": receipt.identifier})
            managed_tasks[provider] = task_id
        assert len(managed_runs) == (0 if real_managed else len(managed_tasks))
        for marker, identifier, driver in expected:
            agent_id = owners.get(marker, agent)
            is_task = marker in (TASK_INPUT, INTERNAL_TASK_INPUT)
            path = f"/api/tasks/{identifier}" if is_task else f"/api/conversations/rounds/{identifier}"
            row = await terminal(path, "SUCCESS" if is_task else "SUCCEEDED")
            execution: dict[str, Any] = row["execution_result"]
            metadata: dict[str, Any] = execution["metadata"]
            assert metadata["driver_code"] == driver and metadata["agent_id"] == agent_id
            if is_task:
                assert execution["result"] == ANSWER
            else:
                assert row["response_text"] == ANSWER
            owner = "task_id" if is_task else "conversation_round_id"
            calls = await request("GET", "/api/llm-calls", params={owner: identifier})
            assert len(calls) == 1, f"Unexpected physical call count for {marker}"
            call = calls[0]
            assert call[owner] == identifier and call["agent_run_id"] == metadata["run_id"]
            assert call["llm_id"] == model and call["agent_id"] == agent_id and call["total_tokens"] == 16
            assert call["purpose"] == ("agent.exec" if is_task else "conversation.text")
            if is_task:
                assert call["task_attempt_id"] == metadata["attempt_id"] and call["task_attempt_id"]
            if driver == "internal":
                assert call["correlation_ref"] is None
            else:
                assert is_task and call["correlation_ref"] == f"task:{identifier}:attempt:{metadata['attempt_id']}"
            assert [item.identifier for item in receipts if item.prompt_marker == marker] == [call["upstream_request_id"]]
            journal.append({"marker": marker, "driver": driver, "operation": identifier, "call": call["id"],
                            "purpose": call["purpose"], "upstream_request_id": call["upstream_request_id"]})
        assert len(receipts) == len(journal) == len(expected) + (len(managed_tasks) if real_managed else 0)
        linked: dict[str, dict[str, str]] = {}
        task_connections: dict[int, int] = {}
        async with get_db_session() as db:
            task_service_id = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "task"))
            assert task_service_id is not None
            for agent_id in (agent, *comparison_agents.values()):
                task_connection = Connection(service_id=task_service_id, agent_id=agent_id, active=True)
                db.add(task_connection)
                await db.flush()
                task_connections[agent_id] = task_connection.id
                db.add(ConnectionFunctionState(connection_id=task_connection.id, function_name="task_run",
                                               state="enabled", enabled=True))

        async def answer_task_request(round_id: str, marker: str, *, allow: bool) -> str:
            round_path = f"/api/conversations/rounds/{round_id}"
            parked = await terminal(round_path, "WAITING_APPROVAL")
            assert not parked["response_text"] and not parked["effect_started"]
            [authorization_id] = parked["execution_result"]["authorization_requests"]

            async def pending_room_choice() -> str | None:
                async with get_db_session() as db:
                    row = await db.get(ActionAuthorization, UUID(authorization_id))
                    assert row is not None and row.status == "pending"
                    assert row.context_key == f"round:{round_id}" and row.capability_name == "task_run"
                    assert await db.scalar(select(Task.id).where(Task.label == marker)) is None
                    assert await db.scalar(select(ConversationTaskLink.id).where(ConversationTaskLink.round_id == UUID(round_id))) is None
                    return str(row.interaction_id) if row.interaction_id is not None else None

            interaction = await poll(pending_room_choice, timeout=30)
            selected_option = "allow" if allow else "deny"
            answered = await request("POST", f"/api/chat/rooms/{parked['room_id']}/interactions/{interaction}/answer",
                                     json={"option_id": selected_option})
            assert answered["selected_option_id"] == selected_option
            return authorization_id

        def record_linked_calls(marker: str, agent_id: int, owners: list[tuple[dict[str, Any], str, str | None]]) -> None:
            for call, operation, actual_driver in owners:
                assert call["agent_id"] == agent_id and call["llm_id"] == model and call["total_tokens"] == 16
                [provider_receipt] = [receipt for receipt in receipts if receipt.prompt_marker == marker
                                      and receipt.purpose == call["purpose"] and receipt.identifier == call["upstream_request_id"]]
                evidence = {"marker": marker, "operation": operation, "call": call["id"], "purpose": call["purpose"],
                            "upstream_request_id": provider_receipt.identifier}
                if actual_driver is not None:
                    evidence["driver"] = actual_driver
                journal.append(evidence)

        launch_inputs = {"directive": LINKED_TASK_INPUTS, "tool": TOOL_TASK_INPUTS, **REVIEW_TASK_INPUTS}
        cases = [(launch, driver, marker) for launch, inputs in launch_inputs.items() for driver, marker in inputs.items()]
        for launch, driver, marker in cases:
            agent_id = agent if driver == "claude_embedded" else comparison_agents[driver]
            directive = launch == "directive"
            reviewed = launch in REVIEW_TASK_INPUTS
            if reviewed:
                async with get_db_session():
                    await set_connection_function_state(task_connections[agent_id], "task_run", "ask")
            question = (f"@task @exec @standard Return the qualification result for {marker}." if directive
                        else f"Please submit a background task to return the qualification result for {marker}.")
            round_id = await submit(marker, agent_id, text=question)
            authorization_id = await answer_task_request(round_id, marker, allow=launch == "approved") if reviewed else None
            round_row = await terminal(f"/api/conversations/rounds/{round_id}", "SUCCEEDED")
            chat_driver = "internal"
            round_metadata = round_row["execution_result"]["metadata"]
            assert round_metadata["driver_code"] == chat_driver
            round_calls = await request("GET", "/api/llm-calls", params={"conversation_round_id": round_id})
            conversation_calls = [call for call in round_calls if call["purpose"] == "conversation.text"]
            expected_conversation_calls = 0 if directive else 2
            assert len(conversation_calls) == expected_conversation_calls, (launch, driver, len(conversation_calls))
            call_owners: list[tuple[dict[str, Any], str, str | None]] = []
            for chat_call in conversation_calls:
                assert chat_call["agent_run_id"] == chat_call["conversation_round_id"] == round_id
                assert chat_call["task_id"] is None and chat_call["task_attempt_id"] is None
                call_owners.append((chat_call, round_id, chat_driver))
            case_key = driver if directive else f"{launch}:{driver}"
            if authorization_id is not None:
                async with get_db_session() as db:
                    [authorization] = await db.scalars(select(ActionAuthorization).where(
                        ActionAuthorization.context_key == f"round:{round_id}", ActionAuthorization.capability_name == "task_run"))
                    assert str(authorization.id) == authorization_id
                    assert authorization.status == ("denied" if launch == "denied" else "completed")
                    attempts = list((await db.scalars(select(ConversationRoundAttempt)
                        .where(ConversationRoundAttempt.round_id == UUID(round_id))
                        .order_by(ConversationRoundAttempt.attempt_number))).all())
                    assert [attempt.status for attempt in attempts] == ["WAITING_APPROVAL", "SUCCESS"]
            if launch == "denied":
                assert round_row["response_text"] == TASK_DECLINED and len(round_calls) == expected_conversation_calls
                async with get_db_session() as db:
                    assert await db.scalar(select(Task.id).where(Task.label == marker)) is None
                    assert await db.scalar(select(ConversationTaskLink.id).where(ConversationTaskLink.round_id == UUID(round_id))) is None
                record_linked_calls(marker, agent_id, call_owners)
                assert authorization_id is not None
                linked[case_key] = {"round": round_id, "conversation_driver": chat_driver, "authorization": authorization_id}
                continue

            submitted: list[dict[str, Any]] = []
            if directive:
                assert round_metadata["deterministic_control"] is True
            else:
                assert round_row["response_text"] == TASK_ACKNOWLEDGEMENT
                assert round_metadata.get("deterministic_control") is not True
                took_action = [item for item in round_row["execution_result"]["messages"] if item["type"] == "tool"]
                submitted = [item for item in took_action if str(item["tool_name"]).endswith("task_run") and item["success"] is True]
            async with get_db_session() as db:
                link_id, task_uuid = (await db.execute(select(ConversationTaskLink.id, ConversationTaskLink.task_id)
                    .where(ConversationTaskLink.round_id == UUID(round_id)))).one()
            task_id = str(task_uuid)
            if not directive:
                [task_receipt] = submitted
                assert task_id in json.dumps(task_receipt)
            task_row = await terminal(f"/api/tasks/{task_id}", "SUCCESS")

            async def delivered(link_id: UUID = link_id, driver: str = driver) -> str | None:
                async with get_db_session() as db:
                    link = await db.get(ConversationTaskLink, link_id)
                    assert link is not None and link.notification_state != "UNKNOWN", (driver, link_id)
                    if link.notification_state == "DELIVERED":
                        assert link.notification_message_id is not None
                        return str(link.notification_message_id)
                    return None

            message_id = await poll(delivered, timeout=45)
            execution = task_row["execution_result"]
            metadata = execution["metadata"]
            managed = driver in MANAGED_PROVIDERS
            result = f"Ran in {driver}." if managed else f"Qualification result for {marker}."
            assert metadata["agent_id"] == agent_id and execution["result"] == result
            messages = (await request("GET", f"/api/chat/rooms/{round_row['room_id']}/messages"))["items"]
            [notification] = [message for message in messages if message["direction"] == "outbound"
                              and result in message["text"]]
            assert notification["id"] == message_id

            [objective_call] = [call for call in round_calls if call["purpose"] == "conversation.task_objective"]
            assert objective_call["agent_run_id"] == objective_call["conversation_round_id"] == round_id
            assert objective_call["task_id"] is None and objective_call["task_attempt_id"] is None
            call_owners.append((objective_call, round_id, None))
            task_calls = await request("GET", "/api/llm-calls", params={"task_id": task_id})
            dispatch_calls = [call for call in task_calls if call["purpose"] == "agent.dispatch"]
            assert len(dispatch_calls) == (0 if directive else 1)
            for dispatched in dispatch_calls:
                assert dispatched["task_id"] == task_id and dispatched["task_attempt_id"]
                assert dispatched["conversation_round_id"] == round_id
                call_owners.append((dispatched, task_id, None))
            if managed:
                assert metadata["driver_code"] == "openai_messages"
                if exec_call := await managed_call(driver, task_id, agent_id, metadata, round_id):
                    call_owners.append((exec_call, task_id, driver))
            else:
                [exec_call] = [call for call in task_calls if call["purpose"] == "agent.exec"]
                assert metadata["driver_code"] == driver and exec_call["purpose"] == "agent.exec"
                assert exec_call["agent_run_id"] == metadata["run_id"]
                assert exec_call["task_id"] == task_id and exec_call["task_attempt_id"] == metadata["attempt_id"]
                assert exec_call["conversation_round_id"] == round_id
                if driver == "claude_embedded":
                    assert exec_call["correlation_ref"] == f"task:{task_id}:attempt:{metadata['attempt_id']}"
                call_owners.append((exec_call, task_id, driver))
            record_linked_calls(marker, agent_id, call_owners)
            linked[case_key] = {"round": round_id, "task": task_id, "notification": message_id,
                               "conversation_driver": chat_driver, "task_driver": metadata["driver_code"]}
            if authorization_id is not None:
                linked[case_key]["authorization"] = authorization_id
        assert len(managed_runs) == (0 if real_managed else 3 * len(MANAGED_PROVIDERS))
        assert len(receipts) == len(journal) == len({item["call"] for item in journal})
        assert {item["upstream_request_id"] for item in journal} == {receipt.identifier for receipt in receipts}
        return journal, managed_tasks, linked


async def submit_claude_task(client: httpx.AsyncClient, agent: int, marker: str) -> UUID:
    created = await client.post("/api/tasks", json={
        "agent_id": agent, "label": marker, "objective": f"<p>{marker}</p>",
        "forced_route": "EXEC", "forced_effort": "standard",
    })
    created.raise_for_status()
    return UUID(created.json()["id"])


async def wait_for_claude_task(
    client: httpx.AsyncClient, task_id: UUID, agent: int, *, timeout: float,
) -> dict[str, Any]:
    async def completed() -> dict[str, Any] | None:
        response = await client.get(f"/api/tasks/{task_id}")
        response.raise_for_status()
        row = response.json()
        if row["status"] in ("CREATE", "DISPATCH", "PLAN", "EXEC"):
            return None
        assert row["status"] == "SUCCESS", (row["status"], row.get("last_error"), row.get("execution_result"))
        result = row["execution_result"]
        assert result["result"] == ANSWER
        assert result["metadata"]["driver_code"] == "claude_embedded" and result["metadata"]["agent_id"] == agent
        return result

    return await poll(completed, timeout=timeout)


async def qualified_task_calls(
    task_id: UUID, model: int, agent: int, receipts: list[Receipt], *, run_id: UUID, expected_attempts: list[UUID],
) -> list[dict[str, str]]:
    from app.llm.models import LLMCall
    from core.database import get_db_session

    async with get_db_session() as db:
        calls = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task_id))).all()
    by_receipt = {call.upstream_request_id: call for call in calls}
    assert len(calls) == len(by_receipt) == len(receipts) == len(expected_attempts)
    rows: list[dict[str, str]] = []
    for receipt, attempt in zip(receipts, expected_attempts, strict=True):
        call = by_receipt[receipt.identifier]
        assert call.status == "completed" and call.total_tokens == 16
        assert call.llm_id == model and call.agent_id == agent and call.purpose == "agent.exec"
        assert call.agent_run_id == run_id
        assert call.task_attempt_id == attempt and call.correlation_ref == f"task:{task_id}:attempt:{attempt}"
        rows.append({"marker": receipt.prompt_marker, "driver": "claude_embedded", "operation": str(task_id),
                     "call": str(call.id), "purpose": str(call.purpose), "upstream_request_id": receipt.identifier})
    return rows


async def exercise_smoke(origin: str, agent: int, model: int, token: str, receipts: list[Receipt]) -> list[dict[str, str]]:
    async with httpx.AsyncClient(base_url=origin, timeout=15, trust_env=False, headers={
        "Authorization": f"Bearer {token}", "X-Editorial-Profile-Version": "1",
    }) as client:
        task_id = await submit_claude_task(client, agent, TASK_INPUT)
        result = await wait_for_claude_task(client, task_id, agent, timeout=35)
    [receipt] = receipts
    assert receipt.prompt_marker == TASK_INPUT
    return await qualified_task_calls(task_id, model, agent, receipts, run_id=UUID(result["metadata"]["run_id"]),
                                      expected_attempts=[UUID(result["metadata"]["attempt_id"])])


async def exercise_task_cancellation(
    origin: str, agent: int, token: str, receipts: list[Receipt], binary: Path, stream: BlockedStream,
) -> dict[str, str]:
    from app.llm.models import LLMCall
    from app.task.models import TaskAttempt
    from core.database import get_db_session

    start = len(receipts)
    async with httpx.AsyncClient(base_url=origin, timeout=15, trust_env=False, headers={
        "Authorization": f"Bearer {token}", "X-Editorial-Profile-Version": "1",
    }) as client:
        task_id = await submit_claude_task(client, agent, TASK_CANCEL)
        path = f"/api/tasks/{task_id}"
        await asyncio.wait_for(stream.ready.wait(), timeout=35)
        assert claude_processes(binary)[0] == 1

        async def cancel() -> bool | None:
            row = await client.get(path)
            row.raise_for_status()
            answer = await client.post(f"{path}/cancel", json={"expected_revision": row.json()["revision"]})
            if answer.status_code == 409:
                return None
            answer.raise_for_status()
            assert answer.json()["status"] == "ERROR"
            return True

        await poll(cancel, timeout=10)
        await asyncio.wait_for(stream.disconnected.wait(), timeout=15)
    [receipt] = receipts[start:]
    assert receipt.prompt_marker == TASK_CANCEL

    async def settled() -> dict[str, str] | None:
        async with get_db_session() as db:
            call = await db.scalar(select(LLMCall).where(LLMCall.upstream_request_id == receipt.identifier))
            if call is None or call.status == "running":
                return None
            assert call.status == "cancelled" and call.task_id == task_id and call.agent_id == agent
            attempt = await db.get(TaskAttempt, call.task_attempt_id)
            if attempt is None or attempt.status == "CLAIMED" or claude_processes(binary) != (0, 0):
                return None
            assert attempt.status == "CANCELLED" and call.purpose == "agent.exec"
            return {"marker": TASK_CANCEL, "driver": "claude_embedded", "operation": str(task_id), "call": str(call.id),
                    "purpose": call.purpose, "upstream_request_id": receipt.identifier}

    return await poll(settled, timeout=15)


@asynccontextmanager
async def recovery_backend(*, crash: Literal["deep", "task"] | None = None) -> AsyncGenerator[asyncio.subprocess.Process]:
    from core import settings

    worker = await asyncio.create_subprocess_exec(
        sys.executable, str(Path(__file__).resolve()), f"--recovery-{crash or 'restart'}",
        # The single crash covers two simultaneous turns. The load probe
        # separately exercises the configured limit, including a single slot.
        env={**os.environ, "CLAUDE_MAX_PROCESSES": str(max(2, settings.CLAUDE_MAX_PROCESSES))},
    )
    try:
        async def listening() -> bool | None:
            if worker.returncode is not None:
                raise RuntimeError(f"Deep recovery worker exited with status {worker.returncode} during startup")
            try:
                _, writer = await asyncio.open_connection("127.0.0.1", 8000)
            except OSError:
                return None
            writer.close()
            await writer.wait_closed()
            return True

        await poll(listening, timeout=75)
        yield worker
    finally:
        if worker.returncode is None:
            worker.terminate()
            try:
                await asyncio.wait_for(worker.wait(), timeout=30)
            except TimeoutError:
                worker.kill()
                await worker.wait()
                raise


async def run_recovery_backend(*, crash: Literal["deep", "task"] | None) -> None:
    from main import app

    if crash == "deep":
        from app.conversation import deep

        persist = deep._persist  # pyright: ignore[reportPrivateUsage]

        async def kill_after_delivery(submission_id: UUID, *args: Any, **kwargs: Any) -> None:
            if kwargs.get("response_message_id") is not None:
                os.kill(os.getpid(), signal.SIGKILL)
            await persist(submission_id, *args, **kwargs)

        deep._persist = kill_after_delivery  # pyright: ignore[reportPrivateUsage]
    elif crash == "task":
        from app.services import McpToolContext, resource_effects

        record_resources = resource_effects.record_tool_resources

        async def kill_before_receipt(ctx: McpToolContext, tool_name: str, arguments: dict[str, Any], result: Any) -> None:
            if ctx.task_id is not None and tool_name == "file_create" and arguments.get("name") == CRASH_DOCUMENT:
                os.kill(os.getpid(), signal.SIGKILL)
            await record_resources(ctx, tool_name, arguments, result)

        resource_effects.record_tool_resources = kill_before_receipt
    await uvicorn.Server(uvicorn.Config(app, host="127.0.0.1", port=8000, lifespan="on",
                                        access_log=False, log_level="warning")).serve()


async def exercise_recovery(
    agent: int, model: int, token: str, receipts: list[Receipt], binary: Path, stream: BlockedStream,
) -> tuple[list[dict[str, str]], dict[str, float | int]]:
    from app.conversation.models import DeepSubmission
    from app.llm.models import LLMCall, LLMProviderPermit
    from app.messenger import Message
    from core.database import get_db_session

    start = len(receipts)
    headers = {"Authorization": f"Bearer {token}", "X-Editorial-Profile-Version": "1"}
    async with httpx.AsyncClient(base_url="http://127.0.0.1:8000", timeout=20, trust_env=False, headers=headers) as client:
        async def submit(path: str, text: str) -> str:
            response = await client.post(f"{path}/messages", json={
                "text": text, "client_message_id": str(uuid4()), "language": "en",
            })
            response.raise_for_status()
            return str(response.json()["id"])

        async def state(path: str, message_id: str) -> dict[str, Any] | None:
            response = await client.get(f"{path}/deep")
            response.raise_for_status()
            return next((item for item in response.json()["submissions"] if item["message_id"] == message_id), None)

        async def completed_reply(path: str, message_id: str, *, timeout: float) -> dict[str, Any]:
            async def completed() -> dict[str, Any] | None:
                item = await state(path, message_id)
                if item is None or item["state"] in {"queued", "running"}:
                    return None
                assert item["state"] == "completed" and item["response_message_id"], item
                return item

            return await poll(completed, timeout=timeout)

        async with recovery_backend(crash="deep") as worker:
            streaming_room = await client.post("/api/chat/rooms", json={"label": "Synthetic in-flight crash", "agent_id": agent})
            streaming_room.raise_for_status()
            streaming_path = f"/api/chat/rooms/{streaming_room.json()['id']}"
            streaming_message_id = await submit(streaming_path, f"@deep {CRASH_STREAM}")
            await asyncio.wait_for(stream.ready.wait(), timeout=25)

            async def partial_output() -> dict[str, Any] | None:
                item = await state(streaming_path, streaming_message_id)
                return item if item is not None and item["sequence"] > 0 else None

            streaming = await poll(partial_output, timeout=15)
            streaming_id = UUID(streaming["id"])
            assert streaming["state"] == "running" and claude_processes(binary)[0] > 0
            created = await client.post("/api/chat/rooms", json={"label": "Synthetic Deep recovery", "agent_id": agent})
            created.raise_for_status()
            path = f"/api/chat/rooms/{created.json()['id']}"
            first_message_id = await submit(path, f"@deep {DEEP_LITERAL}")
            exit_code = await asyncio.wait_for(worker.wait(), timeout=35)
            assert exit_code == -signal.SIGKILL, exit_code
            crashed_at = monotonic()

        await asyncio.wait_for(stream.disconnected.wait(), timeout=10)

        async def no_cli() -> bool | None:
            return True if claude_processes(binary) == (0, 0) else None

        await poll(no_cli, timeout=10)
        async with get_db_session() as db:
            [streaming_call] = (await db.scalars(select(LLMCall).where(LLMCall.deep_submission_id == streaming_id))).all()
            abandoned_call_id = streaming_call.id
            assert streaming_call.status == "running" and streaming_call.upstream_request_id
            assert await db.get(LLMProviderPermit, abandoned_call_id) is not None
            abandoned = await db.scalar(select(DeepSubmission).where(DeepSubmission.message_id == UUID(first_message_id)))
            assert abandoned is not None and abandoned.state == "running"
            assert abandoned.lease_until is not None and abandoned.response_message_id is None
            [delivered] = (await db.scalars(select(Message).where(
                Message.metadata_["deep_submission"].astext == str(abandoned.id),
            ))).all()
            assert delivered.text == DEEP_REPLY
            delivered_id = str(delivered.id)

        async with recovery_backend() as replacement:
            assert replacement.pid != worker.pid
            first = await completed_reply(path, first_message_id, timeout=65)
            recovery_seconds = monotonic() - crashed_at
            assert first["response_message_id"] == delivered_id
            second = await completed_reply(path, await submit(path, DEEP_FOLLOWUP), timeout=25)
            assert second["session_id"] == first["session_id"]

            async def interrupted() -> dict[str, Any] | None:
                item = await state(streaming_path, streaming_message_id)
                if item is None or item["state"] == "running":
                    return None
                assert item["state"] == "interrupted" and item["response_message_id"] is None, item
                assert item["sequence"] >= streaming["sequence"], item
                return item

            await poll(interrupted, timeout=30)

            response = await client.post("/api/llm/anthropic/v1/messages", json={
                "model": "embedded-image-model", "stream": True, "max_tokens": 100,
                "messages": [{"role": "user", "content": LATE_OVERLOAD}],
            })
            response.raise_for_status()
            assert ANSWER in response.text and response.text.count("event: error\n") == 1
            assert '"type":"overloaded_error"' in response.text and "event: message_stop" not in response.text
            assert "Synthetic private detail" not in response.text

            async def settled_call() -> bool | None:
                async with get_db_session() as db:
                    call = await db.get(LLMCall, abandoned_call_id)
                    assert call is not None
                    if call.status == "running":
                        return None
                    assert call.status == "cancelled" and call.completed_at is not None
                    # The durable inference attempt can settle first. Its
                    # reservation still expires on the provider's own lease.
                    return True if await db.get(LLMProviderPermit, abandoned_call_id) is None else None

            await poll(settled_call, timeout=240)
            permit_recovery_seconds = monotonic() - crashed_at

    new = receipts[start:]
    assert [receipt.prompt_marker for receipt in new] == [CRASH_STREAM, DEEP_LITERAL, DEEP_FOLLOWUP, LATE_OVERLOAD]
    async with get_db_session() as db:
        replies = (await db.scalars(select(Message).where(Message.metadata_["deep_submission"].astext == first["id"]))).all()
        [reply] = replies
        assert str(reply.id) == first["response_message_id"] and reply.text == DEEP_REPLY
        assert not await db.scalar(select(Message.id).where(Message.metadata_["deep_submission"].astext == streaming["id"]))
        calls = (await db.scalars(select(LLMCall).where(
            LLMCall.upstream_request_id.in_([receipt.identifier for receipt in new]),
        ))).all()
    by_receipt = {call.upstream_request_id: call for call in calls}
    assert len(calls) == len(by_receipt) == len(new) and all(call.llm_id == model for call in calls)
    assert [by_receipt[item.identifier].status for item in new] == ["cancelled", "completed", "completed", "error"]
    rows: list[dict[str, str]] = []
    for item in new:
        call = by_receipt[item.identifier]
        rows.append({"marker": item.prompt_marker, "driver": "claude_embedded" if call.deep_submission_id else "anthropic",
                     "operation": str(call.deep_submission_id or call.inference_attempt_id or call.id),
                     "call": str(call.id), "purpose": call.purpose or "", "upstream_request_id": item.identifier})
    return rows, {"worker_exit_code": exit_code, "recovery_seconds": round(recovery_seconds, 3),
                  "provider_permit_recovery_seconds": round(permit_recovery_seconds, 3), "delivered_replies": 1}


async def exercise_task_effect_recovery(
    agent: int, model: int, token: str, receipts: list[Receipt], binary: Path,
    *, require_approval: bool = False,
) -> tuple[list[dict[str, str]], dict[str, float | int]]:
    from app.connection import Connection
    from app.connection.facade import set_connection_function_state
    from app.document import Document
    from app.services import ServiceModel
    from app.services.authorization_models import ActionAuthorization
    from app.task import Task, parse_working_set
    from app.task.models import TaskAttempt
    from core.database import get_db_session
    from core.params import Params, params_service

    def document_effect(attempt: TaskAttempt) -> dict[str, object]:
        assert attempt.data is not None
        [effect] = cast(list[dict[str, object]], attempt.data["agent_checkpoint"]["data"]["effects"])
        assert effect["tool_name"] == "file_create"
        return effect

    async with get_db_session() as db:
        files = await db.scalar(select(ServiceModel).where(ServiceModel.code == "file_sharing"))
        assert files is not None
        connection = await db.scalar(select(Connection).where(Connection.agent_id == agent, Connection.service_id == files.id))
        if connection is None:
            connection = Connection(agent_id=agent, service_id=files.id, active=True)
            db.add(connection)
            await db.flush()
        await set_connection_function_state(connection.id, "file_create", "ask" if require_approval else "enabled")
        assert await params_service.set(Params.TASK_SCHEDULER_LEASE_SECONDS, "30")

    start = len(receipts)
    documents = select(Document).where(Document.owner_agent_id == agent, Document.title == CRASH_DOCUMENT)
    review: tuple[UUID, UUID, str] | None = None
    async with httpx.AsyncClient(base_url="http://127.0.0.1:8000", timeout=15, trust_env=False, headers={
        "Authorization": f"Bearer {token}", "X-Editorial-Profile-Version": "1",
    }) as client:
        async with recovery_backend(crash="task") as worker:
            task_id = await submit_claude_task(client, agent, CRASH_TASK)
            if require_approval:
                async def wait_for_approval() -> tuple[UUID, UUID, str] | None:
                    async with get_db_session() as db:
                        task = await db.get(Task, task_id)
                        assert task is not None
                        parked = await db.scalar(select(TaskAttempt).where(
                            TaskAttempt.task_id == task_id, TaskAttempt.status == "WAITING_APPROVAL",
                        ))
                        if parked is None or task.lease_token is not None:
                            assert task.status.value not in {"ERROR", "SUCCESS"}, task.execution_result
                            return None
                        assert task.paused and not (await db.scalars(documents)).all()
                        assert task.data is not None
                        [identifier] = task.data["authorization_requests"]
                        action = await db.get(ActionAuthorization, UUID(identifier))
                        assert action is not None and action.status == "pending" and action.capability_name == "file_create"
                        effect = document_effect(parked)
                        assert effect["status"] == "waiting_for_authorization"
                        return action.id, parked.id, str(effect["operation_id"])

                review = await poll(wait_for_approval, timeout=40)
                answer = await client.post(f"/api/services/action-authorizations/{review[0]}/answer",
                                           json={"approved": True})
                answer.raise_for_status()
                assert answer.json() == {"accepted": True}
            exit_code = await asyncio.wait_for(worker.wait(), timeout=40)
            assert exit_code == -signal.SIGKILL, exit_code
            crashed_at = monotonic()

        async def cli_gone() -> bool | None:
            return True if claude_processes(binary) == (0, 0) else None

        await poll(cli_gone, timeout=10)
        async with get_db_session() as db:
            [created] = (await db.scalars(documents)).all()
            document_id = created.id
            assert created.content == CRASH_CONTENT
            abandoned = await db.get(Task, task_id)
            assert abandoned is not None and abandoned.status.value == "EXEC" and abandoned.lease_token is not None
            initial = await db.scalar(select(TaskAttempt).where(TaskAttempt.lease_token == abandoned.lease_token))
            assert initial is not None
            attempt = initial.id
            effect = document_effect(initial)
            assert effect["status"] == "started"
            operation = effect["operation_id"]
            if review is not None:
                assert attempt != review[1] and operation == review[2]

        async with recovery_backend() as replacement:
            assert replacement.pid != worker.pid
            result = await wait_for_claude_task(client, task_id, agent, timeout=90)
            resumed_attempt = UUID(result["metadata"]["attempt_id"])
            assert resumed_attempt != attempt
            recovery_seconds = monotonic() - crashed_at

    uri = f"document://{document_id}"
    async with get_db_session() as db:
        [created] = (await db.scalars(documents)).all()
        assert created.id == document_id and created.content == CRASH_CONTENT
        completed = await db.get(Task, task_id)
        assert completed is not None
        resumed = await db.get(TaskAttempt, resumed_attempt)
        assert resumed is not None and resumed.task_id == task_id
        effect = document_effect(resumed)
        assert effect["status"] == "completed" and effect["operation_id"] == operation
        assert uri in {item.reference for item in parse_working_set(completed).active()}
    [tool] = [message for message in result["messages"] if message["type"] == "tool" and message["tool_name"] == "file_create"]
    assert tool["success"] is True and uri in json.dumps(tool["tool_result"])
    assert [receipt.prompt_marker for receipt in receipts[start:]] == [CRASH_TASK, CRASH_TASK]
    rows = await qualified_task_calls(task_id, model, agent, receipts[start:], run_id=UUID(result["metadata"]["run_id"]),
                                     expected_attempts=[review[1] if review is not None else attempt, resumed_attempt])
    return rows, {"worker_exit_code": exit_code, "recovery_seconds": round(recovery_seconds, 3), "documents": 1,
                  "approvals": int(review is not None)}


def claude_processes(binary: Path) -> tuple[int, int]:
    count, rss = 0, 0
    for process in Path("/proc").glob("[0-9]*"):
        try:
            if (process / "exe").readlink() != binary:
                continue
            resident_pages = int((process / "statm").read_text().split()[1])
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
        count += 1
        rss += resident_pages * os.sysconf("SC_PAGE_SIZE")
    return count, rss


async def exercise_load(
    origin: str, agent: int, model: int, token: str, receipts: list[Receipt], binary: Path,
    tasks: tuple[str, ...], deep: tuple[str, ...], cancel_ready: asyncio.Event, disconnected: asyncio.Event,
) -> tuple[list[dict[str, str]], dict[str, float | int]]:
    from app.llm.models import LLMCall
    from core import settings
    from core.database import get_db_session

    start = len(receipts)
    submitted: dict[str, float] = {}
    cli_waits: dict[str, float] = {}
    provider_waits: dict[str, float] = {}
    stop_seconds = 0.0
    peaks = {"cli_peak_processes": 0, "cli_peak_rss_bytes": 0}
    stop_sampler = asyncio.Event()

    def record_wait(message: LogMessage) -> None:
        extra = message.record["extra"]
        if "claude_slot_wait_seconds" in extra:
            cli_waits[extra["claude_run_id"]] = extra["claude_slot_wait_seconds"]
        if "embedded_provider_wait_seconds" in extra:
            provider_waits[extra["llm_call_id"]] = extra["embedded_provider_wait_seconds"]

    async def sample() -> None:
        while not stop_sampler.is_set():
            count, rss = claude_processes(binary)
            peaks["cli_peak_processes"] = max(peaks["cli_peak_processes"], count)
            peaks["cli_peak_rss_bytes"] = max(peaks["cli_peak_rss_bytes"], rss)
            await asyncio.sleep(0.05)

    async with httpx.AsyncClient(base_url=origin, timeout=20, trust_env=False, headers={
        "Authorization": f"Bearer {token}", "X-Editorial-Profile-Version": "1",
    }) as client:
        async def request(method: str, path: str, **kwargs: Any) -> Any:
            response = await client.request(method, path, **kwargs)
            response.raise_for_status()
            return response.json() if response.content else None

        async def task(marker: str) -> tuple[str, dict[str, Any]]:
            submitted[marker] = monotonic()
            # Creating an unpaused assigned Task makes it runnable. Manual
            # RUN would interrupt other actions for the same agent.
            created = await request("POST", "/api/tasks", json={
                "agent_id": agent, "label": marker, "objective": f"<p>{marker}</p>",
                "forced_route": "EXEC", "forced_effort": "standard",
            })
            path = f"/api/tasks/{created['id']}"

            async def terminal() -> dict[str, Any] | None:
                row: dict[str, Any] = await request("GET", path)
                if row["status"] in {"CREATE", "DISPATCH", "EXEC", "PLAN"}:
                    return None
                assert row["status"] == "SUCCESS", (marker, row["status"], row.get("last_error"))
                result = row["execution_result"]
                assert result["metadata"]["driver_code"] == "claude_embedded" and result["result"] == ANSWER
                return row

            return marker, await poll(terminal, timeout=75)

        async def submission(marker: str) -> tuple[str, dict[str, Any]]:
            nonlocal stop_seconds
            created = await request("POST", "/api/chat/rooms", json={"label": marker, "agent_id": agent})
            path = f"/api/chat/rooms/{created['id']}"
            submitted[marker] = monotonic()
            message = await request("POST", f"{path}/messages", json={
                "text": f"@deep {marker}", "client_message_id": str(uuid4()), "language": "en",
            })

            async def state() -> dict[str, Any] | None:
                listing = await request("GET", f"{path}/deep")
                return next((item for item in listing["submissions"] if item["message_id"] == message["id"]), None)

            cancelled = marker == LOAD_CANCEL
            stopped_at: float | None = None
            if cancelled:
                running = await poll(state, timeout=30)
                await asyncio.wait_for(cancel_ready.wait(), timeout=35)
                stopped_at = monotonic()
                await request("POST", f"{path}/deep/{running['id']}/stop")
                await asyncio.wait_for(disconnected.wait(), timeout=15)

            async def terminal() -> dict[str, Any] | None:
                item = await state()
                if item is None or item["state"] in {"queued", "running"}:
                    return None
                assert item["state"] == ("interrupted" if cancelled else "completed"), (marker, item)
                assert bool(item["response_message_id"]) != cancelled
                return item

            result = await poll(terminal, timeout=75)
            if stopped_at is not None:
                stop_seconds = monotonic() - stopped_at
            return marker, result

        started = monotonic()
        sink = logger.add(record_wait, level="DEBUG", filter=lambda record: bool(
            {"claude_slot_wait_seconds", "embedded_provider_wait_seconds"} & record["extra"].keys(),
        ))
        try:
            async with asyncio.TaskGroup() as group:
                group.create_task(sample())
                jobs = [*(group.create_task(task(marker)) for marker in tasks),
                        *(group.create_task(submission(marker)) for marker in (*deep, LOAD_CANCEL))]
                try:
                    rows = dict(await asyncio.gather(*jobs))
                finally:
                    stop_sampler.set()
        finally:
            logger.remove(sink)

    new = receipts[start:]
    assert len(new) == len(rows) and {receipt.prompt_marker for receipt in new} == set(rows)
    assert 1 <= peaks["cli_peak_processes"] <= settings.CLAUDE_MAX_PROCESSES and peaks["cli_peak_rss_bytes"] > 0, peaks
    assert claude_processes(binary) == (0, 0), "A completed or interrupted run left a Claude process"
    async with get_db_session() as db:
        calls = (await db.scalars(select(LLMCall).where(
            LLMCall.task_id.in_([UUID(rows[marker]["id"]) for marker in tasks]) |
            LLMCall.deep_submission_id.in_([UUID(rows[marker]["id"]) for marker in (*deep, LOAD_CANCEL)]),
        ))).all()
    by_receipt = {call.upstream_request_id: call for call in calls}
    assert len(calls) == len(by_receipt) == len(new)
    journal: list[dict[str, str]] = []
    for receipt in new:
        marker = receipt.prompt_marker
        row = rows[marker]
        call = by_receipt[receipt.identifier]
        assert call.llm_id == model and call.agent_id == agent
        assert call.status == ("cancelled" if marker == LOAD_CANCEL else "completed"), (marker, call.status)
        if marker in tasks:
            metadata = row["execution_result"]["metadata"]
            assert call.purpose == "agent.exec" and str(call.task_id) == row["id"]
            assert str(call.task_attempt_id) == metadata["attempt_id"] and str(call.agent_run_id) == metadata["run_id"]
        else:
            assert call.purpose == "conversation.deep" and str(call.deep_submission_id) == row["id"]
            assert str(call.deep_session_id) == row["session_id"]
        journal.append({"marker": marker, "driver": "claude_embedded", "operation": row["id"], "call": str(call.id),
                        "purpose": call.purpose or "", "upstream_request_id": receipt.identifier})
    waits = {receipt.prompt_marker: receipt.started - submitted[receipt.prompt_marker] for receipt in new}
    assert {str(call.agent_run_id) for call in calls} == cli_waits.keys()
    assert {str(call.id) for call in calls} == provider_waits.keys()
    if len(deep) + 1 > settings.CLAUDE_MAX_PROCESSES:
        assert max(cli_waits.values()) >= 0.1, "The load did not exercise the process queue"
    return journal, {**peaks, "cli_process_limit": settings.CLAUDE_MAX_PROCESSES,
                     "cli_slot_max_wait_seconds": round(max(cli_waits.values()), 3),
                     "provider_slot_max_wait_seconds": round(max(provider_waits.values()), 3),
                     "tasks_completed": len(tasks), "deep_completed": len(deep), "deep_interrupted": 1,
                     "task_max_wait_seconds": round(max(waits[marker] for marker in tasks), 3),
                     "deep_max_wait_seconds": round(max(waits[marker] for marker in (*deep, LOAD_CANCEL)), 3),
                     "deep_stop_seconds": round(stop_seconds, 3),
                     "wall_seconds": round(monotonic() - started, 3)}


def qualification_revision() -> str:
    from core.settings import settings

    if settings.APP_ENV != "test" or settings.POSTGRES_HOST != "embedded-harness-db" or settings.POSTGRES_DB != "test_db":
        raise RuntimeError("Embedded harness image qualification requires its isolated database")
    if os.geteuid() == 0:
        raise RuntimeError("Test the image's unprivileged runtime user")
    revision = settings.APP_BUILD_REVISION
    if revision == "unknown" or revision != os.environ["QUALIFICATION_REVISION"]:
        raise RuntimeError("The backend image does not contain the expected source revision")
    return revision


async def main() -> None:
    from core.settings import settings

    revision = qualification_revision()
    from main import app
    from app.harness.claude_workspace import WORKSPACE_ROOT

    binary = (Path(claude_agent_sdk.__file__).resolve().parent / "_bundled" / "claude").resolve()
    child = await asyncio.create_subprocess_exec(str(binary), "--version", stdout=asyncio.subprocess.PIPE)
    output, _ = await asyncio.wait_for(child.communicate(), timeout=10)
    assert child.returncode == 0 and output.strip()
    start = monotonic()
    release = asyncio.Event()
    receipts: list[Receipt] = []
    managed_runs: dict[str, ManagedRun] = {}
    mode = os.environ.get("QUALIFICATION_MODE", "full")
    if mode not in ("full", "task", "smoke"):
        raise ValueError("Select the full, task, or smoke image qualification")
    if mode == "task":
        from app.harness.claude_task_client import TASK_CLAUDE_TRANSPORT

        assert os.access(TASK_CLAUDE_TRANSPORT, os.X_OK), "The native Claude Task transport must be packaged"
    batch_size = int(os.environ.get("QUALIFICATION_BATCH_SIZE", "0"))
    if batch_size and not 2 <= batch_size <= 24:
        raise ValueError("The load batch must contain between 2 and 24 successful tasks and rooms")
    tasks = tuple(f"SYNTHETIC-LOAD-TASK-{index:02d}-INPUT" for index in range(batch_size))
    deep = tuple(f"SYNTHETIC-LOAD-DEEP-{index:02d}-INPUT" for index in range(batch_size))
    load_inputs = frozenset((*tasks, *deep, LOAD_CANCEL)) if batch_size else frozenset[str]()
    blocked_streams = {LOAD_CANCEL: BlockedStream(), CRASH_STREAM: BlockedStream(), TASK_CANCEL: BlockedStream()}
    load_metrics: dict[str, float | int] = {}
    managed_images = {provider: image for provider in MANAGED_PROVIDERS
                      if (image := os.environ.get(f"QUALIFICATION_IMAGE_{provider}"))}
    if managed_images and set(managed_images) != set(MANAGED_PROVIDERS):
        raise ValueError("Select both real managed runtime images for this qualification")
    real_managed = bool(managed_images)
    if mode != "full" and (batch_size or real_managed):
        raise ValueError("Load and managed runtimes require the full image qualification")
    managed_tasks: dict[str, str] = {}
    linked: dict[str, dict[str, str]] = {}
    crash_metrics: dict[str, float | int] = {}
    task_crash_metrics: dict[str, float | int] = {}
    async with server(provider_app(receipts, release, load_inputs, blocked_streams,
                                   managed_runs, real_managed=real_managed)) as model_url:
        agent, model, token = await seed(model_url)
        comparison_agents = await seed_comparison_agents(agent, model_url, real_managed=real_managed) if mode == "full" else {}
        async with server(app, port=8000, lifespan="on", bind="0.0.0.0" if real_managed else "127.0.0.1") as origin:
            if mode != "full":
                journal = await exercise_smoke(origin, agent, model, token, receipts)
                if mode == "task":
                    journal.append(await exercise_task_cancellation(origin, agent, token, receipts, binary,
                                                                   blocked_streams[TASK_CANCEL]))
            else:
                journal, managed_tasks, linked = await exercise(origin, agent, model, token, receipts, release,
                                                                comparison_agents, managed_runs, real_managed=real_managed)
            if batch_size:
                load_journal, load_metrics = await exercise_load(origin, agent, model, token, receipts, binary,
                                                               tasks, deep, blocked_streams[LOAD_CANCEL].ready,
                                                               blocked_streams[LOAD_CANCEL].disconnected)
                journal.extend(load_journal)
        if mode in ("full", "task"):
            recovered_tasks, task_crash_metrics = await exercise_task_effect_recovery(
                agent, model, token, receipts, binary, require_approval=mode == "task",
            )
            journal.extend(recovered_tasks)
        if mode == "full":
            recovered, crash_metrics = await exercise_recovery(agent, model, token, receipts, binary, blocked_streams[CRASH_STREAM])
            journal.extend(recovered)
    assert len(receipts) == len(journal) == len({operation["call"] for operation in journal})
    assert {receipt.identifier for receipt in receipts} == {operation["upstream_request_id"] for operation in journal}
    assert not list(WORKSPACE_ROOT.glob("claude-turn-*")), "The SDK workspaces must be removed"
    assert not list(Path("/data").glob("claude-turn-*")), "Claude must not use the data volume"
    print(json.dumps({"revision": revision, "image": os.environ["QUALIFICATION_BACKEND_IMAGE"], "mode": mode,
                      "python": platform.python_version(), "architecture": platform.machine(),
                      "sdk": version("claude-agent-sdk"), "cli": output.decode().strip(),
                      "elapsed_seconds": round(monotonic() - start, 3), "provider_receipts": len(receipts),
                      "unique_journal_calls": len(journal), "operations": journal,
                      "conversation_workers": settings.CONVERSATION_WORKER_CONCURRENCY, "claude_load": load_metrics,
                      "deep_crash": crash_metrics, "task_crash": task_crash_metrics,
                      "managed_tasks": managed_tasks,
                      "linked_tasks": {key: value for key, value in linked.items() if ":" not in key},
                      "tool_tasks": {key.removeprefix("tool:"): value for key, value in linked.items() if key.startswith("tool:")},
                      "reviewed_tools": {key: value for key, value in linked.items() if key.split(":", 1)[0] in REVIEW_TASK_INPUTS},
                      "managed_images": managed_images}))


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["--recovery-deep"]:
            qualification_revision()
            asyncio.run(run_recovery_backend(crash="deep"))
        case ["--recovery-task"]:
            qualification_revision()
            asyncio.run(run_recovery_backend(crash="task"))
        case ["--recovery-restart"]:
            qualification_revision()
            asyncio.run(run_recovery_backend(crash=None))
        case []:
            asyncio.run(main())
        case _:
            raise ValueError("Unknown qualification arguments")
