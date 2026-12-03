"""Exercise the subscription through a native Task, the durable gateway and real HTTP."""

import asyncio
import builtins
from base64 import urlsafe_b64encode
from importlib.util import resolve_name
import json
from uuid import uuid4

from aiohttp import web
import pytest
from sqlalchemy import select

from app.agent import registry
from app.agent.models import Agent, Title
from app.harness import rust_driver, rust_task_loop
from app.llm import LlmProfile
from app.llm.models import LLMCall, LLMCallEvent, LLMInference, LLMInferenceAttempt
from app.llm.provider_models import LLM, LLMProvider
from app.llm import subscription_policy
from app.services import sync_integrated_service_connections
from app.skill import skill_service
from app.task import scheduler
from app.task.models import Task, TaskStatus
from bridge.openai import codex_oauth
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


responses_sse = inference_fixtures.responses_sse


def _token(identity: str) -> str:
    claims = {"sub": identity, "https://api.openai.com/auth": {"chatgpt_account_id": "synthetic-account"}}
    payload = urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("=")
    return f"header.{payload}.signature"


async def _run_task(task_id) -> None:
    claim = await scheduler._claim_specific(task_id, priority=0)
    assert claim is not None, "The synthetic Task must be available to the scheduler."
    await scheduler._run_claimed_action(claim[0], claim[1], claim[-1])


@pytest.mark.asyncio
@pytest.mark.parametrize("fast", [False, True])
async def test_native_codex_task_refreshes_once_and_recovers_without_resubmitting(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, fast,
):
    binary = runtime_binary(RuntimeFeature.BRIDGED_RESPONSES_TRANSPORT)
    assert binary is not None
    db = inference_db
    initial_token, refreshed_token = _token("first-access"), _token("rotated-access")
    refresh = "initial-synthetic-refresh"
    rotated_refresh = "rotated-synthetic-refresh"
    # Explicit selection keeps this journey independent of the rollout default,
    # but still exercises real driver registration outside development.
    assert not rust_driver.settings.is_dev
    assert registry.require_available_driver(rust_driver.RUST_HARNESS.code) == rust_driver.RUST_HARNESS
    monkeypatch.setattr(subscription_policy, "_chatgpt_acknowledged", None)
    base_url = f"http://127.0.0.1:{unused_tcp_port}"
    monkeypatch.setattr(codex_oauth, "CODEX_OAUTH_TOKEN_URL", f"{base_url}/oauth/token")
    owner = UserModel(email="synthetic-codex-owner@example.test", hashed_password="unused")
    outsider = UserModel(email="synthetic-codex-outsider@example.test", hashed_password="unused")
    title = Title(label="Synthetic subscription role", gender="X")
    db.add_all([owner, outsider, title])
    await db.flush()

    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-codex"))
    if provider is None:
        provider = LLMProvider(name="Synthetic subscription", catalog_code="openai-codex")
        db.add(provider)
    provider.provider_type = "openai_codex"
    provider.base_url = f"{base_url}/backend-api/codex"
    provider.user_id = owner.id
    provider.is_active = provider.subscription_acknowledged = True
    encryption = get_encryption_service()
    provider.oauth_credentials = encryption.encrypt(json.dumps({
        "access_token": initial_token, "refresh_token": refresh,
    }))
    llm_name = "gpt-6-astra:fast" if fast else "gpt-6-astra"
    model = LLM(provider=provider, code=f"synthetic-codex-{uuid4().hex}", llm_name=llm_name,
                label="Synthetic subscription model", is_subscription=True, context_length=32_768,
                cost_per_input_token=1.0, cost_per_output_token=2.0)
    db.add(model)
    await db.flush()
    profile = LlmProfile(label="Synthetic subscription profile", text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    agent = Agent(code=f"codex-{uuid4().hex}", first_name="Synthetic", last_name="Agent",
                  user_id=owner.id, title_id=title.id, profile_id=profile.id,
                  agent_driver=rust_driver.RUST_HARNESS.code)
    db.add(agent)
    await db.flush()
    await sync_integrated_service_connections(agent.id)
    skill = await skill_service.get_by_code("galaris")
    await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")

    async def create_task(requester: UserModel) -> Task:
        task = Task(label="Synthetic subscription task", objective="<p>Return the synthetic answer.</p>",
                    status=TaskStatus.DISPATCH, forced_route="EXEC", forced_effort="standard",
                    agent=agent, requester_user_id=requester.id, data={})
        db.add(task)
        await db.commit()
        return task

    answer = "<p>Synthetic subscription answer.</p>"
    commentary = "Synthetic internal commentary."
    requests = []
    refreshes = []

    async def responses(incoming: web.Request) -> web.Response:
        auth = incoming.headers.get("Authorization")
        assert incoming.headers.get("ChatGPT-Account-ID") == "synthetic-account"
        assert incoming.headers.get("originator") == "codex_cli_rs"
        assert incoming.headers.get("User-Agent") == "codex_cli_rs/0.0.0 (Galaris)"
        body = await incoming.json()
        assert body["model"] == "gpt-6-astra"
        assert body.get("service_tier") == ("priority" if fast else None)
        assert body["stream"] is True and body["store"] is False
        assert "reasoning.encrypted_content" in body["include"]
        assert not {"temperature", "top_p", "max_output_tokens"} & body.keys()
        requests.append(body)
        if auth == f"Bearer {initial_token}":
            return web.json_response({"error": {"message": "Synthetic expired access token"}}, status=401)
        assert auth == f"Bearer {refreshed_token}"
        return web.Response(text=responses_sse({
            "id": "synthetic-codex-response", "object": "response", "created_at": 1,
            "status": "completed", "model": body["model"],
            "output": [
                {"id": "private-commentary", "type": "message", "role": "assistant", "status": "completed",
                 "phase": "commentary", "content": [{"type": "output_text", "annotations": [], "text": commentary}]},
                {"id": "answer", "type": "message", "role": "assistant", "status": "completed",
                 "phase": "final_answer", "content": [{"type": "output_text", "annotations": [], "text": answer}]},
            ],
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        }, empty_terminal=True), content_type="text/event-stream")

    async def oauth(incoming: web.Request) -> web.Response:
        form = await incoming.post()
        assert form["grant_type"] == "refresh_token" and form["refresh_token"] == refresh
        refreshes.append(True)
        return web.json_response({"access_token": refreshed_token, "refresh_token": rotated_refresh,
                                  "expires_in": 3600})

    calls_to_native_http = []
    launch = asyncio.create_subprocess_exec

    async def observe_native_http(*args, **kwargs):
        if args[:2] == (str(binary), "responses-http"):
            calls_to_native_http.append(True)
        return await launch(*args, **kwargs)

    monkeypatch.setattr(asyncio, "create_subprocess_exec", observe_native_http)
    imports: list[str] = []
    import_original = builtins.__import__

    def reject_sdk(name, globals=None, locals=None, fromlist=(), level=0):
        package = globals.get("__package__") if globals else None
        module = resolve_name("." * level + name, package) if level and package else name
        for candidate in (module, *(f"{module}.{attribute}" for attribute in (fromlist or ()))):
            if candidate in {"app.llm.legacy_inference", "app.llm.legacy_protocol_decoder", "app.llm.pydantic_ai_utils"} or (
                candidate == "pydantic_ai" or candidate.startswith("pydantic_ai.")
            ):
                imports.append(candidate)
                raise ImportError(f"Native subscription must not import {candidate}.")
        return import_original(name, globals, locals, fromlist, level)

    journaled = asyncio.Event()
    relay = rust_task_loop.relay_native_turn

    async def interrupt_after_provider(*args, **kwargs):
        result = await relay(*args, **kwargs)
        if not journaled.is_set() and not kwargs["replay"]:
            journaled.set()
            await asyncio.Future()
        return result

    monkeypatch.setattr(rust_task_loop, "relay_native_turn", interrupt_after_provider)
    app = web.Application()
    app.router.add_post("/backend-api/codex/responses", responses)
    app.router.add_post("/oauth/token", oauth)
    server = web.AppRunner(app, handler_cancellation=True)
    await server.setup()
    try:
        await web.TCPSite(server, "127.0.0.1", unused_tcp_port).start()
        monkeypatch.setattr(builtins, "__import__", reject_sdk)
        task = await create_task(owner)
        waiter = asyncio.create_task(journaled.wait())
        worker = asyncio.create_task(_run_task(task.id))
        try:
            async with asyncio.timeout(15):
                await asyncio.wait({waiter, worker}, return_when=asyncio.FIRST_COMPLETED)
            await db.refresh(task)
            assert journaled.is_set(), (task.last_error, task.get_execution_result())
        finally:
            waiter.cancel()
            worker.cancel()
            await asyncio.gather(waiter, worker, return_exceptions=True)

        async with asyncio.timeout(15):
            await _run_task(task.id)
        await db.refresh(task)
        outcome = task.get_execution_result()
        assert task.status is TaskStatus.SUCCESS and outcome is not None and outcome.result == answer
        assert outcome.metadata["inference_backend"] == "rust_task_loop"
        assert len(requests) == len(calls_to_native_http) == 2 and len(refreshes) == 1
        assert requests[0] == requests[1]
        [call] = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id))).all()
        assert call.status == "completed" and call.requested_model == model.code and call.effective_model == llm_name
        assert call.requester_user_id == owner.id and call.cost == 0 and call.inference_cost > 0
        assert outcome.metadata["llm_call_ids"] == [str(call.id)]
        [inference] = (await db.scalars(select(LLMInference).join(
            LLMInferenceAttempt, LLMInferenceAttempt.inference_id == LLMInference.id,
        ).where(LLMInferenceAttempt.id == call.inference_attempt_id))).all()
        assert inference.status == "completed" and inference.request["body"]["model"] == model.code
        events = (await db.scalars(select(LLMCallEvent.payload).where(LLMCallEvent.call_id == call.id))).all()
        published = [event["message"] for event in events if event["kind"] == "message"]
        assert any(message.get("tool_name") == "thinking" and message["content"] == commentary for message in published)
        assert all(commentary not in message["content"] for message in published if message["type"] == "text")
        journal = str((inference.request, events))
        assert all(secret not in journal for secret in (initial_token, refreshed_token, refresh, rotated_refresh))
        await db.refresh(provider)
        assert provider.oauth_credentials is not None
        credentials = json.loads(encryption.decrypt(provider.oauth_credentials))
        assert credentials["access_token"] == refreshed_token and credentials["refresh_token"] == rotated_refresh

        denied = await create_task(outsider)
        async with asyncio.timeout(15):
            await _run_task(denied.id)
        await db.refresh(denied)
        assert denied.status is not TaskStatus.SUCCESS
        assert len(requests) == len(calls_to_native_http) == 2 and len(refreshes) == 1
        assert not imports
    finally:
        await server.cleanup()
