"""An explicit text request can create one Task without changing the configured driver."""

import asyncio
import json
from uuid import uuid4

import httpx
import httpx2
import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent import Agent
from app.chat.tests.test_attachment_http import attachment_context as attachment_context
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.conversation import controller, scheduler
from app.conversation.models import ConversationRound, ConversationTaskLink
from app.conversation.service import claim_next_round
from app.harness import conversation as harness
from app.llm import LLM, LLMCallPurpose, LLMProvider, LlmProfile
from app.llm.models import LLMCall
from app.messenger import inbound
from app.messenger.events import Signal
from app.messenger.service import handle_incoming
from app.services import ServiceModel, sync_integrated_service_connections
from app.services.authorization_models import ActionAuthorization
from app.services.facade import answer_action, wake_authorization_context
from app.task import Task
from app.task import runner as task_runner
from core import settings
from core.database import get_db_session
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", ["approved", "denied", "backup", "other_model", "disabled_tool"])
async def test_chat_creates_exactly_one_authorized_task_on_the_qualified_internal_profile(
    attachment_context, inference_db, monkeypatch, unused_tcp_port, responses_sse, scenario,
):
    db, chat = inference_db, attachment_context
    agent_id, user_id, room_id = chat["agent_id"], chat["user_id"], chat["room_id"]
    agent = await db.get(Agent, agent_id)
    assert agent is not None
    await sync_integrated_service_connections(agent_id)
    connection = await db.scalar(select(Connection.id).join(ServiceModel, Connection.service_id == ServiceModel.id)
                                 .where(Connection.agent_id == agent_id, ServiceModel.code == "task"))
    assert connection is not None
    await set_connection_function_state(connection, "task_run", "disabled" if scenario == "disabled_tool" else "ask",
                                        commit=False)
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openrouter"))
    assert provider is not None
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/api/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-openrouter-key")
    provider.is_active = True
    model_name = "deepseek/deepseek-r1" if scenario == "other_model" else "deepseek/deepseek-chat"
    primary = LLM(code=f"creation-chat-{uuid4().hex}", provider=provider, llm_name=model_name, label="Synthetic OpenRouter",
                  cost_per_input_token=1, cost_per_output_token=2)
    objective = LLM(code=f"creation-objective-{uuid4().hex}", provider=provider, llm_name="openai/gpt-4o-mini",
                    label="Synthetic formatter", cost_per_input_token=1, cost_per_output_token=2)
    db.add_all([primary, objective])
    await db.flush()
    profile = LlmProfile(label="Synthetic Task from Chat", text_low_llm_id=primary.id, text_standard_llm_id=objective.id,
                         text_low_reasoning_effort="none", text_standard_reasoning_effort="none")
    db.add(profile)
    await db.flush()
    agent.agent_driver = "internal"
    agent.profile_id = profile.id
    agent.fallback_profile_id = None
    if scenario == "backup":
        standby = LlmProfile(label="Synthetic standby", text_low_llm_id=objective.id)
        db.add(standby)
        await db.flush()
        agent.fallback_profile_id = standby.id
    await db.commit()

    monkeypatch.setattr(settings, "APP_ENV", "prod")
    signal = Signal("synthetic-internal-task-creation")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
    # Test the creation and receipt, not what the separately scheduled Task does.
    monkeypatch.setattr(task_runner, "go_next", lambda *_args, **_kwargs: None)

    async def no_external_http(_transport, request):
        assert request.method == "GET", request.url.path
        return httpx.Response(200, json={"data": []})

    monkeypatch.setattr(httpx.AsyncHTTPTransport, "handle_async_request", no_external_http)
    monkeypatch.setattr(httpx2.AsyncHTTPTransport, "handle_async_request", no_external_http)
    source = "Mettre à jour le catalogue du phare synthétique."
    prompt = f"Crée une tâche : {source}"
    arguments = {"label": source, "objective": f"<p>{source}</p>"}
    invented = f"document://{uuid4()}"
    submitted = []

    async def respond(request):
        body = await request.json()
        assert request.headers["Authorization"] == "Bearer synthetic-openrouter-key"
        assert body["stream"] is True and body["store"] is False and "previous_response_id" not in body
        [tool] = body["tools"]
        name = tool["name"]
        call_id = f"synthetic-{len(submitted)}"
        submitted.append(name)
        if name == "task_run":
            assert body["model"] == "deepseek/deepseek-chat" and body["input"][-1]["content"] == prompt
            assert {key: value["enum"][0] for key, value in tool["parameters"]["properties"].items()} == arguments
            output = arguments
        else:
            assert name == "task_objective" and body["model"] == "openai/gpt-4o-mini"
            assert source in json.dumps(body["input"], ensure_ascii=False)
            if len(submitted) == 2:
                output = {"label": "Catalogue du phare", "objective": f"<p>Utiliser {invented}.</p>"}
            else:
                assert body["input"][-1]["type"] == "function_call_output"
                assert body["input"][-1]["call_id"] == "synthetic-1"
                output = {"label": "Catalogue du phare", "objective": "<p>Conserver le format actuel du catalogue.</p>"}
        wire = responses_sse({
            "id": f"response-{call_id}", "object": "response", "status": "completed", "created_at": 1,
            "model": body["model"], "output": [{"type": "function_call", "id": f"item-{call_id}", "name": name,
                "arguments": json.dumps(output), "call_id": call_id, "status": "completed"}],
            "usage": {"input_tokens": 9, "output_tokens": 2, "total_tokens": 11},
        }, empty_terminal=True)
        return web.Response(text=wire, content_type="text/event-stream")

    async def execute():
        async with get_db_session():
            round_ = await claim_next_round("synthetic-internal-task-creation")
            assert round_ is not None and round_.lease_token is not None and round_.driver_code == "internal"
            key, lease = round_.id, round_.lease_token
        await scheduler._execute(key, lease)
        return key

    server = web.Application()
    server.router.add_post("/api/v1/responses", respond)
    server_runner = web.AppRunner(server, handler_cancellation=True)
    await server_runner.setup()
    try:
        await web.TCPSite(server_runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            response = await chat["client"].post(f"/api/chat/rooms/{room_id}/messages", headers=chat["headers"],
                json={"text": prompt, "client_message_id": str(uuid4())})
            assert response.status_code == 201, response.text
            round_id = await execute()
            async with get_db_session() as observe:
                saved = await observe.get(ConversationRound, round_id)
                assert saved is not None and not saved.effect_started
                assert await observe.scalar(select(Task.id).where(Task.agent_id == agent_id)) is None
                approvals = (await observe.scalars(select(ActionAuthorization).where(
                    ActionAuthorization.context_key == f"round:{round_id}",
                ))).all()
                if scenario not in {"approved", "denied"}:
                    assert not approvals and not submitted and saved.last_error
                    return
                assert saved.status == "WAITING_APPROVAL", saved.last_error
                [approval] = approvals
                assert approval.status == "pending" and approval.capability_name == "task_run"
                assert submitted == ["task_run"]
                approval_id = approval.id
                assert await answer_action(approval_id, user_id=user_id, approved=scenario == "approved")
            assert await wake_authorization_context(agent_id, f"round:{round_id}")
            assert await execute() == round_id
    finally:
        await server_runner.cleanup()

    async with get_db_session() as observe:
        saved = await observe.get(ConversationRound, round_id)
        assert saved is not None and saved.status == "SUCCEEDED" and saved.driver_code == "internal", saved and saved.last_error
        assert saved.execution_result["metadata"]["inference_backend"] == "rust_conversation_task_creation"
        tasks = (await observe.scalars(select(Task).where(Task.agent_id == agent_id))).all()
        links = (await observe.scalars(select(ConversationTaskLink.task_id).where(
            ConversationTaskLink.round_id == round_id,
        ))).all()
        calls = (await observe.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id))).all()
        assert len(calls) == len(submitted) and all(call.status == "completed" and call.cost > 0 for call in calls)
        authorization = await observe.get(ActionAuthorization, approval_id)
        assert authorization is not None
        if scenario == "approved":
            [task] = tasks
            assert authorization.status == "completed"
            assert links == [task.id] and saved.effect_started and task.requester_user_id == user_id
            assert task.label == "Catalogue du phare" and source in task.objective and invented not in task.objective
            assert not task.data.get("_resolved_write_targets")
            assert submitted == ["task_run", "task_objective", "task_objective"]
            prep_calls = [call for call in calls if call.purpose == LLMCallPurpose.CONVERSATION_TASK_OBJECTIVE]
            assert task.cost == pytest.approx(sum(call.cost for call in prep_calls))
        else:
            assert authorization.status == "denied" and not tasks and not links and submitted == ["task_run"]
        assert await claim_next_round("synthetic-internal-task-creation") is None
