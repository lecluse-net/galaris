"""Exercise Chat independently of Work harness reassignment through authenticated APIs."""

import asyncio
from uuid import UUID, uuid4

from httpx import AsyncClient
import pytest
from sqlalchemy import select

from app.agent import Agent, Title
from app.connection import Connection
from app.conversation import ConversationRound, ConversationRoundMessage
from app.conversation.service import build_turn, claim_next_round, complete_round
from app.harness import claude_driver
from app.harness.conversation import HarnessConversationController
from app.harnesses.models import AgentHarness, Harness
from app.llm import profile_service
from app.llm.models import LLMCall
from app.llm.profile_models import LlmProfile
from app.services import ServiceModel
from core.authorize import Assignment, Role
from core.database import get_db_session, middleware
from core.user.auth_service import create_access_token_for_user
from core.user.models import User
from core.util import get_encryption_service
from main import app
from tests.test_embedded_claude_chat_effects import _http_server
from tests.test_inference_lifecycle import runtime  # noqa: F401 - shared provider fixture


@pytest.mark.asyncio
@pytest.mark.parametrize("assignment", ["claude_embedded", "openai_messages"])
async def test_chat_uses_pydantic_during_work_harness_reassignment(
    runtime, committed_database, monkeypatch, tmp_path, assignment,
):
    db, model, requests, mode = runtime
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", tmp_path)
    mode["concurrent"] = True
    gate = mode["gate"] = asyncio.Event()
    model.provider.max_concurrent_calls = 3

    user = User(email=f"rollback-{uuid4().hex}@example.test", hashed_password="unused")
    profile = LlmProfile(label="Synthetic rollback", text_low_llm_id=model.id, text_standard_llm_id=model.id)
    db.add_all([user, profile])
    await db.flush()
    role = await db.scalar(select(Role).where(Role.code == "admin"))
    title = await db.scalar(select(Title.id).limit(1))
    service = await db.scalar(select(ServiceModel).where(ServiceModel.code == "chat"))
    assert role is not None and title is not None and service is not None
    db.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
    external = assignment != "claude_embedded"
    work_driver = "openai_messages" if external else assignment
    agent = Agent(user_id=user.id, title_id=title, code=f"rollback-{uuid4().hex}",
                  first_name="Synthetic", last_name="Rollback", profile_id=profile.id, agent_driver=work_driver)
    db.add(agent)
    await db.flush()
    db.add(Connection(service_id=service.id, agent_id=agent.id, active=True))
    if external:
        harness = Harness(name="Synthetic external endpoint", provider_code=assignment,
                          driver_code=assignment, enabled=True, base_url="https://unused-external-runtime.invalid/v1",
                          model="synthetic")
        db.add(harness)
        await db.flush()
        agent.work_harness_id = harness.id
        assignment_record = AgentHarness(
            agent_id=agent.id, provider_code=assignment, harness_id=harness.id, lifecycle_status="ready",
            runtime_base_url="https://unused-external-runtime.invalid", runtime_model="synthetic-work-model",
            runtime_token_encrypted=get_encryption_service().encrypt("synthetic-rollback-credential"),
        )
        db.add(assignment_record)
    await db.commit()
    assert await profile_service.set_current_profile_id(profile.id)
    token = await create_access_token_for_user(user, db, role_id=role.id)
    await db.commit()

    async with _http_server(app) as origin, AsyncClient(
        base_url=origin, headers={"Authorization": f"Bearer {token}"}, timeout=15, trust_env=False,
    ) as client, asyncio.timeout(40):
        monkeypatch.setattr(claude_driver, "CLAUDE_GATEWAY", f"{origin}/api/llm/anthropic")

        async def select_harness(driver):
            response = await client.put(f"/api/harnesses/agents/{agent.id}", json={"driver_code": driver})
            assert response.status_code == 202, response.text
            assert response.json()["driver_code"] == driver

        async def submit(label):
            room = await client.post("/api/chat/rooms", json={"agent_id": agent.id, "label": label})
            assert room.status_code == 201, room.text
            response = await client.post(f"/api/chat/rooms/{room.json()['id']}/messages", json={
                "client_message_id": str(uuid4()), "text": label, "language": "en",
            })
            assert response.status_code == 201, response.text
            round_ = await db.scalar(select(ConversationRound).join(
                ConversationRoundMessage, ConversationRoundMessage.round_id == ConversationRound.id,
            ).where(ConversationRoundMessage.message_id == UUID(response.json()["id"])))
            assert round_ is not None
            return round_

        async def run_next(round_id, expected_driver):
            async with get_db_session():
                round_ = await claim_next_round("claude-rollback-test")
                assert round_ is not None and round_.id == round_id and round_.lease_token is not None
                lease_token = round_.lease_token
                turn = await build_turn(round_id, lease_token=lease_token)
            assert turn.driver_code == expected_driver
            outcome = await HarnessConversationController().run(turn)
            assert outcome.execution_result is not None
            assert outcome.execution_result.metadata["driver_code"] == expected_driver
            async with get_db_session():
                assert await complete_round(round_id, outcome, lease_token=lease_token) == "SUCCEEDED"

        if external:
            selection = (await client.get(f"/api/harnesses/agents/{agent.id}")).raise_for_status().json()
            assert selection["driver_code"] == work_driver and selection["provider_code"] == assignment
            round_ = await submit("Synthetic Pydantic conversation on an external-harness agent")
            assert round_.driver_code == "internal"
            gate.set()
            await run_next(round_.id, "internal")
            assert (await client.get(f"/api/harnesses/agents/{agent.id}")).raise_for_status().json() == selection
            return

        first = await submit("Synthetic Chat in-flight")
        queued = await submit("Synthetic Chat queued")
        assert first.driver_code == queued.driver_code == "internal"
        first_worker = asyncio.create_task(run_next(first.id, "internal"))
        try:
            while not requests:
                if first_worker.done():
                    await first_worker
                    pytest.fail("Chat finished without visiting the provider")
                await asyncio.sleep(0.01)
            await select_harness("internal")
            assert not first_worker.done()
            new = await submit("Synthetic Pydantic after rollback")
            assert new.driver_code == "internal"
            gate.set()
            await first_worker
        finally:
            gate.set()
            if not first_worker.done():
                first_worker.cancel()
                await asyncio.gather(first_worker, return_exceptions=True)

        await run_next(queued.id, "internal")
        await run_next(new.id, "internal")
        for round_ in (first, queued, new):
            await db.refresh(round_)
            assert round_.driver_code == "internal" and round_.status == "SUCCEEDED"
            call = await db.scalar(select(LLMCall).where(
                LLMCall.conversation_round_id == round_.id, LLMCall.purpose == "conversation.text",
            ))
            assert call is not None and call.agent_run_id == round_.id and call.work_id is None
            assert call.correlation_ref is None

        await select_harness("claude_embedded")
        reassigned = await submit("Synthetic Chat after work harness reassignment")
        assert reassigned.driver_code == "internal"
        await run_next(reassigned.id, "internal")
