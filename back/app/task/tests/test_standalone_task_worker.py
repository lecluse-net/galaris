"""App Task → native worker → real HTTP provider → durable PostgreSQL receipt."""

import asyncio
import json
import os
from collections.abc import Mapping
from dataclasses import dataclass
from typing import Any
from uuid import UUID, uuid4

import pytest
from aiohttp import web
from sqlalchemy import delete, select, text, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent import Agent, Title
from app.llm import LLM, LLMProvider
from app.llm.models import LLMCall, LLMProviderPermit
from app.llm.profile_models import LlmProfile
from app.services.authorization_models import RuntimeActionPermission
from app.skill.models import AgentSkill, Skill
from app.task.models import Task, TaskAttempt, TaskStatus
from core.authorize import Assignment
from core.http.tests.test_native_http import _RUNTIME, _standalone
from core.settings import settings
from core.user import create_access_token
from core.user.models import User
from core.util import get_encryption_service
from tests.authorization_fixtures import grant_privileges


async def launch(task: UUID) -> asyncio.subprocess.Process:
    assert settings.POSTGRES_DB.startswith("test_concurrency_")
    environment = {**os.environ, "PATH": "/nonexistent", "POSTGRES_DB": settings.POSTGRES_DB}
    return await asyncio.create_subprocess_exec(
        _RUNTIME, "task-execute-native", "--task", str(task), env=environment,
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
    )


async def expect(process: asyncio.subprocess.Process, state: str, code: int = 0) -> None:
    async with asyncio.timeout(10):
        output, error = await process.communicate()
    assert process.returncode == code, (output, error)
    assert json.loads(output) == {"state": state}


async def awaiting_upstream(process: asyncio.subprocess.Process, arrived: asyncio.Event) -> None:
    event_task = asyncio.create_task(arrived.wait())
    exit_task = asyncio.create_task(process.wait())
    try:
        async with asyncio.timeout(8):
            await asyncio.wait((event_task, exit_task), return_when=asyncio.FIRST_COMPLETED)
        if not arrived.is_set():
            output, error = await process.communicate()
            pytest.fail(f"Worker exited before any HTTP request ({process.returncode}): {output!r} {error!r}")
    finally:
        event_task.cancel()
        exit_task.cancel()
        await asyncio.gather(event_task, exit_task, return_exceptions=True)


def event(payload: Mapping[str, Any]) -> bytes:
    return f"event: {payload['type']}\ndata: {json.dumps(payload)}\n\n".encode()


def completed_response() -> web.Response:
    body = event({
        "type": "response.output_text.delta",
        "output_index": 0,
        "delta": "A synthetic answer",
    }) + event({
        "type": "response.completed",
        "response": {
            "id": "resp_synthetic_standalone", "status": "completed", "output": [],
            "usage": {"input_tokens": 8, "output_tokens": 4, "total_tokens": 12,
                      "input_tokens_details": {"cached_tokens": 3}},
        },
    })
    return web.Response(body=body, content_type="text/event-stream")


@dataclass(frozen=True)
class SyntheticAgent:
    owner: int
    model: int
    provider: int
    agent: int
    role: int
    headers: dict[str, str]


async def configure_agent(
    factory: async_sessionmaker[AsyncSession], port: int, *,
    skill: bool = False, tool: bool = False, text_model: bool = True,
    email_domain: str = "example.test",
) -> SyntheticAgent:
    async with factory.begin() as db:
        user = User(email=f"standalone-{uuid4().hex}@{email_domain}",
                    hashed_password="unused", is_active=True, language="en")
        provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
        if provider is None:
            provider = LLMProvider(name="Synthetic direct OpenAI", catalog_code="openai-api")
            db.add(provider)
        provider.is_active = True
        provider.base_url = f"http://127.0.0.1:{port}/v1"
        provider.api_key = get_encryption_service().encrypt("synthetic-standalone-key")
        provider.configuration = {}
        model = LLM(provider=provider, code=f"standalone-{uuid4().hex}", llm_name="gpt-4o-mini",
                    label="Synthetic text model", cost_per_input_token=2,
                    cost_per_cached_input_token=1, cost_per_output_token=4,
                    output_text=text_model)
        db.add_all([user, model])
        await db.flush()
        await grant_privileges(db, user.id, "TASK_EDIT", "TASK_ACCESS")
        grant = (await db.scalars(select(Assignment).where(Assignment.user_id == user.id))).one()
        profile = LlmProfile(label="Synthetic direct standard profile", text_standard_llm_id=model.id)
        agent = Agent(user_id=user.id, title=Title(label="Synthetic native text Agent", gender="N"),
                      first_name="Synthetic", last_name="Text", code=f"standalone-{uuid4().hex}",
                      profile=profile)
        db.add(agent)
        await db.flush()
        # The normal default Galaris Skill is real, not a harness fixture.
        default = (await db.scalars(select(Skill).where(Skill.code == "galaris", Skill.owner_agent_id.is_(None)))).one()
        assert default.enabled and default.global_enabled
        if not skill:
            db.add(AgentSkill(agent_id=agent.id, skill_id=default.id, active=False))
        if tool:
            db.add(RuntimeActionPermission(
                agent_id=agent.id, approver_user_id=user.id, runtime="internal",
                capability_name="synthetic.read", configuration_fingerprint="a" * 64, policy_version=1,
            ))
        token = create_access_token({
            "sub": user.email, "user_id": user.id, "auth_version": user.auth_version, "role_id": grant.role_id,
        })
        return SyntheticAgent(user.id, model.id, provider.id, agent.id, grant.role_id, {
            "Authorization": f"Bearer {token}", "X-Editorial-Profile-Version": "1",
        })


@pytest.mark.asyncio
@pytest.mark.parametrize("journey", [
    "plain", "lost_ack", "lost_receipt", "skill", "tool", "scope", "revoked", "revoked_during", "non_text",
])
async def test_selected_app_task_has_one_native_provider_slot(committed_database, unused_tcp_port, journey):
    arrived = asyncio.Event()
    release = asyncio.Event()
    received: list[dict[str, Any]] = []

    async def responses(request: web.Request) -> web.StreamResponse:
        assert request.headers.get("Authorization") == "Bearer synthetic-standalone-key"
        received.append(await request.json())
        arrived.set()
        await release.wait()
        return completed_response()

    app = web.Application()
    app.router.add_post("/v1/responses", responses)
    runner = web.AppRunner(app)
    await runner.setup()
    await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
    processes: list[asyncio.subprocess.Process] = []

    async def worker(task: UUID) -> asyncio.subprocess.Process:
        process = await launch(task)
        processes.append(process)
        return process

    async def closed_ledger(task: UUID) -> LLMCall:
        async with asyncio.timeout(5):
            while True:
                async with committed_database() as db:
                    call = await db.scalar(select(LLMCall).where(LLMCall.task_id == task))
                    if call is not None and call.status == "completed":
                        return call
                await asyncio.sleep(0.02)

    try:
        agent = await configure_agent(committed_database, unused_tcp_port,
                                      skill=journey == "skill", tool=journey == "tool",
                                      text_model=journey != "non_text")
        headers = agent.headers
        owner, model_id, provider_id, agent_id, role_id = agent.owner, agent.model, agent.provider, agent.agent, agent.role
        async with _standalone(settings.POSTGRES_DB) as http:
            destination = "<p>Use galaris://file/synthetic</p>" if journey == "scope" else "<p>Say <strong>hello</strong>.</p>"
            response = await http.post("/api/tasks", headers=headers, json={
                "label": "Synthetic Task submitted from the form", "agent_id": agent_id,
                "objective": destination, "ai": True,
            })
            assert response.status_code == 201, response.text
            task_id = UUID(response.json()["id"])
            if journey == "revoked":
                async with committed_database.begin() as db:
                    await db.execute(delete(Assignment).where(Assignment.user_id == owner))

            if journey in {"skill", "tool", "scope", "revoked", "non_text"}:
                await expect(await worker(task_id), "model_unavailable" if journey == "non_text" else "ineligible", 3)
                async with committed_database() as db:
                    task = await db.get(Task, task_id)
                    assert task is not None and task.status == TaskStatus.CREATE and task.attempt_count == 0
                    assert await db.scalar(select(LLMCall.id).where(LLMCall.task_id == task_id)) is None
                assert not received
                return

            first = await worker(task_id)
            await awaiting_upstream(first, arrived)
            # While the first submission is open, the same native command cannot
            # create another lease, reserve a second physical slot, or POST twice.
            await expect(await worker(task_id), "busy", 3)
            assert len(received) == 1
            if journey == "lost_ack":
                async with committed_database.begin() as db:
                    await db.execute(text("SELECT id FROM tasks WHERE id=:task FOR NO KEY UPDATE"), {"task": task_id})
                    release.set()
                    original = await closed_ledger(task_id)
                    assert first.returncode is None
                    first.kill()
                    await first.wait()
                # Replay does not need the now unavailable provider.
                async with committed_database.begin() as db:
                    await db.execute(update(LLMProvider).where(LLMProvider.id == provider_id).values(is_active=False))
            elif journey == "lost_receipt":
                first.kill()
                await first.wait()
                release.set()
                async with committed_database() as db:
                    original = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task_id))).one()
                    assert original.status == "running"
            elif journey == "revoked_during":
                async with committed_database.begin() as db:
                    await db.execute(delete(Assignment).where(Assignment.user_id == owner))
                release.set()
                await expect(first, "lost_lease", 3)
                original = await closed_ledger(task_id)
                await expect(await worker(task_id), "ineligible", 3)
                async with committed_database.begin() as db:
                    task = await db.get(Task, task_id)
                    assert task and task.status == TaskStatus.EXEC and task.execution_result is None
                    db.add(Assignment(user_id=owner, role_id=role_id))
            else:
                release.set()
                await expect(first, "completed")
                original = await closed_ledger(task_id)

            if journey.startswith("lost_") or journey == "revoked_during":
                async with committed_database.begin() as db:
                    await db.execute(text("UPDATE tasks SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=:task"),
                                     {"task": task_id})
                await expect(await worker(task_id), "failed" if journey == "lost_receipt" else "completed",
                             1 if journey == "lost_receipt" else 0)

            await expect(await worker(task_id), "immutable")
            successful = journey != "lost_receipt"
            async with committed_database() as db:
                task = await db.get(Task, task_id)
                assert task and task.status == (TaskStatus.SUCCESS if successful else TaskStatus.ERROR)
                assert task.attempt_count == 1 and task.lease_token is None
                attempt = (await db.scalars(select(TaskAttempt).where(TaskAttempt.task_id == task_id))).one()
                call = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task_id))).one()
                assert call.id == original.id and call.task_attempt_id == original.task_attempt_id == attempt.id
                assert call.agent_id == agent_id and call.llm_id == model_id and call.requester_user_id == owner
                assert attempt.data["agent_run"]["request_run_id"] == str(call.agent_run_id)
                assert await db.scalar(select(LLMProviderPermit.call_id).where(LLMProviderPermit.call_id == call.id)) is None
                assert task.execution_result["success"] is successful
                if successful:
                    assert task.execution_result["result"] == call.response_text == "A synthetic answer"
                    assert call.upstream_request_id == "resp_synthetic_standalone"
                    assert task.execution_result["usage"]["token_quality"] == "exact"
                    assert (call.input_tokens, call.output_tokens, call.cache_read_tokens) == (8, 4, 3)
                    assert call.cost == task.cost == attempt.cost == pytest.approx((5 * 2 + 3 + 4 * 4) / 1_000_000)
                else:
                    assert call.status == "error" and not call.response_text and task.cost == 0.0
                revision = task.revision
            assert len(received) == 1
            assert received[0]["input"][-1] == {"role": "user", "content": "Say hello."}
            assert received[0]["store"] is False and "tools" not in received[0]
            detail = await http.get(f"/api/tasks/{task_id}", headers=headers)
            assert detail.status_code == 200 and detail.json()["revision"] == revision
    finally:
        release.set()
        for process in processes:
            if process.returncode is None:
                process.kill()
                await process.wait()
        await runner.cleanup()
