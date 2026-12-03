import asyncio
import builtins
import httpx
import json
import threading
from datetime import datetime, timedelta, timezone
from importlib.util import resolve_name
from uuid import uuid4

import pytest
import pytest_asyncio
from httpx import ASGITransport, AsyncClient
from sqlalchemy import event, select, text, update

from app.agent.contracts import AIResult
from core.database import get_db_session
from core.native_runtime import RuntimeFeature, runtime_binary
from app.llm import llm_call_service
from app.llm import inference_journal as journal
from app.llm import (
    inference_execution as execution, inference_lifecycle as lifecycle,
    inference_reader as reader, inference_store as store,
)
from app.llm import inference_notifications as notifications
from app.llm.call_capture import InferenceOwner, inference_owner
from app.llm.facade import (
    start_inference,
    prepare_inference,
    read_inference,
    control_inference,
    stream_inference,
    read_inference_result,
)
from app.llm.models import LLMCall, LLMCallEvent, LLMInference, LLMInferenceAttempt
from app.llm.inference_journal import append_events
from tests.test_text_inference import configure_provider, request_for


@pytest_asyncio.fixture
async def runtime(committed_database, monkeypatch, responses_sse):
    monkeypatch.setattr(llm_call_service, "AsyncSessionLocal", committed_database)
    async with get_db_session() as db:
        llm, requests, mode = await configure_provider(db, monkeypatch, responses_sse)
        try:
            yield db, llm, requests, mode
        finally:
            await execution.stop()


@pytest.mark.asyncio
async def test_protocol_can_omit_a_private_image_preview_without_altering_the_provider_request(runtime):
    from app.llm.facade import proxy_chat_completion
    from app.llm.models import LLMCallEvent

    db, model, requests, mode = runtime
    mode.update(concurrent=True, chat_json="Synthetic image response")
    image = "data:image/png;base64,aW1hZ2U="
    response = await proxy_chat_completion({"model": model.code, "messages": [{"role": "user", "content": [
        {"type": "text", "text": "Describe this image"}, {"type": "image_url", "image_url": {"url": image}},
    ]}]}, task_id=None, retain_image_preview=False)
    assert response.status_code == 200 and len(requests) == 1 and image in json.dumps(requests[0])
    call = await db.scalar(select(LLMCall).where(LLMCall.llm_id == model.id))
    assert call is not None and "[private image omitted]" in json.dumps(call.request_messages)
    event = await db.scalar(select(LLMCallEvent).where(LLMCallEvent.call_id == call.id, LLMCallEvent.sequence == 0))
    assert event is not None and "[private image omitted]" in json.dumps(event.payload)
    assert image not in json.dumps(event.payload)


async def state(key, expected):
    async with asyncio.timeout(10):
        while True:
            snapshot = await read_inference(key)
            if snapshot.status == expected:
                return snapshot
            if snapshot.status == "failed":
                pytest.fail(str(snapshot.attempts[-1].result))
            await asyncio.sleep(0.02)


@pytest.mark.asyncio
@pytest.mark.parametrize(("protocol", "stream"), [
    ("chat", False), ("chat", True), ("responses", False), ("responses", True),
])
async def test_durable_wire_codec_does_not_invoke_the_legacy_sdk(runtime, monkeypatch, protocol, stream):
    # Refuse the compatibility path even if a previous test cached an SDK module.
    # Keep attempts visible if a gateway branch catches the ImportError.
    sdk_imports: list[str] = []
    import_module = builtins.__import__
    legacy_adapters = {
        "app.llm.legacy_inference", "app.llm.legacy_protocol_decoder",
        "app.llm.legacy_provider_profile", "app.llm.pydantic_ai_utils",
    }

    def require_native_import(name, globals=None, locals=None, fromlist=(), level=0):
        package = globals.get("__package__") if globals else None
        module = resolve_name("." * level + name, package) if level and package else name
        for candidate in (module, *(f"{module}.{attribute}" for attribute in (fromlist or ()))):
            if candidate in legacy_adapters or candidate == "pydantic_ai" or candidate.startswith("pydantic_ai."):
                sdk_imports.append(candidate)
                raise ImportError(f"The native gateway must not import {candidate}.")
        return import_module(name, globals, locals, fromlist, level)

    monkeypatch.setattr(builtins, "__import__", require_native_import)

    from app.llm.contracts import ProtocolInferenceRequest
    from app.llm.protocol_inference import protocol_response

    _, model, requests, mode = runtime
    mode.update(concurrent=True, chat_json="Bonjour !", responses_json=True)

    key = uuid4()
    request = ProtocolInferenceRequest(
        llm_id=model.id, protocol=protocol, sdk_request=True, prompt="Synthetic wire request",
        purpose="lab.mechanism_run",
        body={"model": model.code, "stream": stream,
              "messages" if protocol == "chat" else "input": [{"role": "user", "content": "Synthetic wire request"}]},
    )
    response = await protocol_response(request, inference_id=key)
    if stream:
        wire = b"".join([chunk if isinstance(chunk, bytes) else chunk.encode() async for chunk in response.body_iterator])
        assert b"[DONE]" in wire if protocol == "chat" else b"response.completed" in wire
    else:
        assert ("choices" if protocol == "chat" else "output") in json.loads(response.body)
    snapshot = await state(key, "completed")
    result = snapshot.attempts[-1].result
    assert result.result == "Bonjour !"
    assert result.metadata["stream_decoder" if stream else "response_decoder"] == "rust"
    assert len(requests) == 1
    assert not sdk_imports


@pytest.mark.asyncio
@pytest.mark.parametrize(("protocol", "stream"), [
    ("chat", False), ("chat", True), ("responses", False), ("responses", True),
])
async def test_missing_durable_codec_fails_before_provider_or_cost(runtime, monkeypatch, protocol, stream):
    from app.llm import protocol_inference
    from app.llm.contracts import ProtocolInferenceRequest

    db, model, requests, _ = runtime
    select_binary = protocol_inference.runtime_binary
    monkeypatch.setattr(protocol_inference, "runtime_binary", lambda feature: (
        None if feature is RuntimeFeature.DURABLE_PROTOCOL_CODEC else select_binary(feature)
    ))
    request = ProtocolInferenceRequest(
        llm_id=model.id, protocol=protocol, sdk_request=True, prompt="Synthetic wire request",
        purpose="lab.mechanism_run",
        body={"model": model.code, "stream": stream,
              "messages" if protocol == "chat" else "input": [{"role": "user", "content": "Synthetic wire request"}]},
    )
    key = uuid4()
    with pytest.raises(RuntimeError, match="Install or rebuild the matching backend runtime"):
        await protocol_inference.protocol_response(request, inference_id=key)
    snapshot = await state(key, "failed")
    assert len(snapshot.attempts) == 1 and snapshot.attempts[0].call_ids == []
    assert snapshot.attempts[0].result.metadata.get("provider_unavailable") is not True
    assert requests == []
    assert (await db.scalars(select(LLMCall).where(LLMCall.llm_id == model.id))).all() == []


@pytest.mark.asyncio
@pytest.mark.parametrize("status", [200, 400])
async def test_responses_compaction_keeps_opaque_result_without_a_codec(runtime, monkeypatch, status):
    from uuid import UUID

    from app.llm import protocol_inference

    db, llm, _, _ = runtime
    select_binary = protocol_inference.runtime_binary
    monkeypatch.setattr(protocol_inference, "runtime_binary", lambda feature: (
        None if feature is RuntimeFeature.DURABLE_PROTOCOL_CODEC else select_binary(feature)
    ))
    response_body = (
        {"id": "synthetic-compaction", "object": "response.compaction", "output": [
            {"type": "compaction", "id": "synthetic-item", "encrypted_content": "opaque-synthetic-contents"},
        ]}
        if status == 200 else {"error": {"message": "Synthetic compaction rejected", "code": "unsupported_input"}}
    )
    sent = []

    def upstream(request):
        assert request.url.path.endswith("/responses/compact")
        sent.append(json.loads(request.content))
        return httpx.Response(status, json=response_body)

    # Override the synthetic provider specifically for the compaction wire shape.
    class CompactionClient(AsyncClient):
        def __init__(self, **kwargs):
            super().__init__(**{**kwargs, "transport": httpx.MockTransport(upstream)})

    monkeypatch.setattr(protocol_inference.proxy_service.httpx, "AsyncClient", CompactionClient)
    payload = {"model": llm.code, "input": "Synthetic context to compact"}
    response = await protocol_inference.proxy_responses(payload, operation="compact", task_id=None)
    assert response.status_code == status and json.loads(response.body) == response_body
    assert len(sent) == 1 and sent[0]["input"] == payload["input"]

    key = UUID(response.headers["x-galaris-inference-id"])
    events = [event async for event in stream_inference(key)]
    [terminal] = [event.result for event in events if event.kind == "result"]
    assert terminal.success is (status == 200)
    if status == 200:
        assert json.loads(terminal.result) == response_body
    else:
        assert terminal.result == "" and not terminal.messages
    [call] = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == llm.id))).all()
    assert call.status == ("completed" if status == 200 else "error")
    assert json.loads(call.raw_response) == response_body


@pytest.mark.asyncio
@pytest.mark.parametrize("native", [False, True], ids=["compatibility-reader", "rust-reader"])
async def test_reopening_historical_transcript_preserves_opaque_parts_without_provider_calls(
    runtime, monkeypatch, native,
):
    from app.llm.call_capture import TextCallCapture, text_call_capture

    _, llm, requests, _ = runtime
    if native:
        assert runtime_binary(RuntimeFeature.INFERENCE_TRANSCRIPT) is not None

        async def reject_python_reader(*_args):
            pytest.fail("Rust should read this archive without the Python compatibility reader.")

        monkeypatch.setattr(store, "transcript", reject_python_reader)
    else:
        supported = reader._command.supported
        monkeypatch.setattr(reader._command, "supported",
                            lambda feature=None: feature != RuntimeFeature.INFERENCE_TRANSCRIPT and supported(feature))

    # Write the archived request and response representation directly at the
    # real journal boundary. No historical SDK or provider needs to be loaded.
    inputs = [
        {"kind": "request", "parts": [{"part_kind": "user-prompt", "content": [
            {"kind": "image-url", "url": "synthetic://image", "provider_metadata": {"opaque": "à"}}
        ]}]}
    ]
    outputs = [
        {"kind": "response", "provider_response_id": "synthetic-response", "parts": [
            {"part_kind": "thinking", "signature": "opaque-signed-data", "content": "synthetic"},
            {"part_kind": "tool-call", "tool_call_id": "synthetic-call", "args": '{"value": 1}'},
            {"part_kind": "future-provider-part", "metadata": {"n": 2**100 + 1, "null": None}},
        ]}
    ]
    request = request_for(llm)
    key = await lifecycle.create(request, inference_id=None, authority=None, prepared=False)
    claimed = await lifecycle.claim(key)
    assert claimed is not None
    owner, _ = claimed

    async def ignore_event(_event):
        pass

    capture = TextCallCapture({
        **request.model_dump(mode="json"), "sdk_messages": inputs, "pydantic_ai_version": "2.61.0",
    }, ignore_event)
    owner_token = inference_owner.set(owner)
    capture_token = text_call_capture.set(capture)
    try:
        async with get_db_session():
            call = await llm_call_service.create_running_call(
                purpose=request.purpose, task_id=None, agent_run_id=None, agent_id=None, llm_id=llm.id,
                provider_name="synthetic", provider_code=None, requested_model=llm.llm_name,
                effective_model=llm.llm_name, stream=True, request_body={},
            )
        await llm_call_service.finalize_call(call.id, trace={})
        result = AIResult(prompt=request.prompt, system_prompt=request.system_prompt, result="Bonjour !")
        async with journal.attempt_journal(owner):
            await journal.persist_events(call.id, [{
                "kind": "result", "result": result.model_dump(mode="json"), "sdk_response": outputs,
            }])
    finally:
        text_call_capture.reset(capture_token)
        inference_owner.reset(owner_token)

    # Resume without starting a worker. The new attempt must not borrow the
    # physical call transcript from the one already journaled.
    await lifecycle.command(key, "pause", uuid4(), expected_revision=None)
    await lifecycle.finish(owner, result, interrupted=False)
    assert (await read_inference(key)).status == "paused"
    await lifecycle.command(key, "resume", uuid4(), expected_revision=None)
    attempt, next_attempt = (await read_inference(key)).attempts
    assert attempt.id == owner.attempt_id and attempt.call_ids == [call.id]

    reopened = await reader.transcript(key, attempt.id)
    assert reopened == [*inputs, *outputs]
    assert type(reopened[1]["parts"][2]["metadata"]["n"]) is int
    assert await reader.transcript(key, next_attempt.id) == []
    with pytest.raises(LookupError):
        await reader.transcript(uuid4(), attempt.id)
    assert requests == []


@pytest.mark.asyncio
@pytest.mark.parametrize("notifications", [True, False], ids=["listen", "missed-notification"])
async def test_provider_capacity_survives_worker_loss_until_reconciliation(runtime, monkeypatch, notifications):
    import os
    import sys
    from contextlib import ExitStack, nullcontext
    from textwrap import dedent
    from uuid import UUID
    from app.llm.models import LLMProviderPermit
    from app.llm.provider_models import LLMProvider
    from app.llm import provider_permits

    if notifications:
        # Admission within five seconds must use the database notification.
        monkeypatch.setattr(provider_permits, "uniform", lambda *_: 60)
    else:
        monkeypatch.setattr(provider_permits, "subscribe", lambda *_: nullcontext(asyncio.Event()))

    db, llm, _, _ = runtime
    provider = await db.get(LLMProvider, llm.llm_provider_id)
    provider.max_concurrent_calls = 1
    await db.commit()
    database = db.bind.url.database
    assert database.startswith("test_concurrency_")
    worker = await asyncio.create_subprocess_exec(sys.executable, "-B", "-c", dedent("""
        import asyncio, sys
        from core.database import get_db_session
        from core.database.model_loader import load_models
        from app.llm.llm_call_service import create_running_call
        load_models()
        async def hold():
            async with get_db_session():
                call = await create_running_call(purpose=None, task_id=None, agent_run_id=None, agent_id=None,
                    llm_id=int(sys.argv[1]), provider_name="synthetic", provider_code=None,
                    requested_model="synthetic", effective_model="synthetic", stream=True, request_body={})
                print(call.id, flush=True)
            await asyncio.Event().wait()
        asyncio.run(hold())
    """), str(llm.id), env={**os.environ, "POSTGRES_DB": database}, stdout=asyncio.subprocess.PIPE)

    async def contend():
        async with get_db_session():
            return await llm_call_service.create_running_call(purpose=None, task_id=None, agent_run_id=None,
                agent_id=None, llm_id=llm.id, provider_name="synthetic", provider_code=None,
                requested_model="synthetic", effective_model="synthetic", stream=True, request_body={})

    contender = None
    monitor = ExitStack()
    try:
        async with asyncio.timeout(60):
            original = UUID((await worker.stdout.readline()).decode().strip())
        worker.kill()
        await worker.wait()
        past = datetime.now(timezone.utc) - timedelta(minutes=10)
        await db.execute(update(LLMCall).where(LLMCall.id == original).values(updated_at=past))
        await db.commit()
        released = monitor.enter_context(provider_permits.subscribe(db.get_bind().engine, provider.id))
        if notifications:
            await asyncio.wait_for(released.wait(), 5)  # LISTEN is installed on its dedicated connection.
            released.clear()
        contender = asyncio.create_task(contend())
        assert await llm_call_service.reconcile_stale_running_calls(stale_after=timedelta(seconds=1)) == 0
        with pytest.raises(asyncio.TimeoutError):
            await asyncio.wait_for(asyncio.shield(contender), 0.15)
        await db.execute(update(LLMProviderPermit).where(LLMProviderPermit.call_id == original).values(expires_at=past))
        await db.commit()
        assert await llm_call_service.reconcile_stale_running_calls(stale_after=timedelta(seconds=1)) == 1
        if notifications:
            await asyncio.wait_for(released.wait(), 5)
            released.clear()
        following = await asyncio.wait_for(contender, timeout=5)
        assert (await db.get(LLMCall, original)).status == "cancelled"
        assert await db.get(LLMProviderPermit, original) is None
        await llm_call_service.finalize_call(following.id, trace={})
        if notifications:
            await asyncio.wait_for(released.wait(), 5)
        assert await db.get(LLMProviderPermit, following.id) is None
    finally:
        monitor.close()
        if worker.returncode is None:
            worker.kill()
            await worker.wait()
        if contender is not None:
            contender.cancel()
            await asyncio.gather(contender, return_exceptions=True)


@pytest.mark.asyncio
async def test_native_physical_admission_preserves_attribution_and_budget(runtime, monkeypatch):
    from decimal import Decimal

    from app.llm.budget import BudgetUnavailable, bounds
    from app.llm.budget_models import InferenceBudget, InferenceCreditGrant
    from app.llm.call_capture import TextCallCapture, text_call_capture
    from app.llm.models import LLMProviderPermit
    from app.llm.provider_models import LLM, LLMProvider
    from core.user import UserModel

    assert runtime_binary(RuntimeFeature.PHYSICAL_CALL_ADMISSION) is not None
    db, model, _, _ = runtime
    user = UserModel(email="native-budget@example.test", hashed_password="unused")
    provider = LLMProvider(name="Alternate synthetic provider", base_url="https://alternate.test/v1",
                           provider_type="openai_compatible")
    db.add_all([user, provider])
    await db.flush()
    policy = InferenceBudget(user_id=user.id, session_limit=Decimal("1"), weekly_limit=Decimal("1"),
                             monthly_limit=Decimal("1"), weekly_reset_hour=25)
    alternate = LLM(llm_provider_id=provider.id, code="native-budget-alternate",
                    label="Alternate", llm_name="alternate")
    db.add_all([policy, alternate])
    await db.commit()
    account = user.id

    async def reject_contextual(*_args, **_kwargs):
        pytest.fail("A standard physical call used contextual Python admission.")

    monkeypatch.setattr(llm_call_service, "_persist_running_call", reject_contextual)

    async def noop(_event):
        pass

    async def reserve(model_id):
        async with get_db_session():
            return await llm_call_service.create_running_call(
                purpose=None, task_id=None, agent_run_id=None, agent_id=None, llm_id=model_id,
                provider_name="synthetic", provider_code=None, requested_model="synthetic",
                effective_model="synthetic", stream=False, request_body={}, requester_user_id=account,
            )

    capture = TextCallCapture({"prompt": "Synthetic journal payload"}, noop)
    token = text_call_capture.set(capture)
    try:
        call = await reserve(model.id)
    finally:
        text_call_capture.reset(token)
    assert call.user_id == account and capture.call_ids == [call.id]
    permit = await db.get(LLMProviderPermit, call.id)
    entry = await db.scalar(select(LLMCallEvent).where(LLMCallEvent.call_id == call.id))
    await db.refresh(policy)
    assert permit is not None and permit.provider_id == model.llm_provider_id
    assert entry is not None and entry.sequence == 0 and entry.payload == {
        "kind": "request", "request": capture.request,
    }
    assert policy.session_started_at == call.started_at

    # A different provider has capacity but shares the same account budget.
    with pytest.raises(BudgetUnavailable) as busy:
        await reserve(alternate.id)
    assert busy.value.detail()["code"] == "inference_budget_busy"
    await llm_call_service.finalize_call(call.id, trace={})
    await db.execute(update(LLMCall).where(LLMCall.id == call.id).values(
        status="error", inference_cost=1.25, deleted_at=datetime.now(timezone.utc)))
    # Only the credit bound to this weekly window offsets spending. The
    # archived failure still counts against all three envelopes.
    week_start, _ = bounds("weekly", call.started_at, policy)
    db.add_all([
        InferenceCreditGrant(id=uuid4(), user_id=account, period="weekly", amount=Decimal("0.5"),
                             window_start=week_start),
        InferenceCreditGrant(id=uuid4(), user_id=account, period="monthly", amount=Decimal("9")),
    ])
    await db.commit()
    with pytest.raises(BudgetUnavailable) as exhausted:
        await reserve(alternate.id)
    assert exhausted.value.detail()["periods"] == ["session", "monthly"]
    _, month_end = bounds("monthly", call.started_at, policy)
    assert exhausted.value.resets_at == month_end
    assert await db.scalar(select(LLMCall.id).where(LLMCall.llm_id == alternate.id)) is None
    assert await db.scalar(select(LLMProviderPermit.call_id).where(
        LLMProviderPermit.provider_id == provider.id)) is None


@pytest.mark.asyncio
async def test_native_physical_admission_cancels_the_call_when_ack_is_interrupted(runtime, monkeypatch):
    from app.llm import call_admission, provider_scheduler
    from app.llm.models import LLMProviderPermit

    assert runtime_binary(RuntimeFeature.PHYSICAL_CALL_ADMISSION) is not None
    db, model, _, _ = runtime
    committed = asyncio.Event()
    finish = asyncio.Event()
    reserve = call_admission.reserve

    async def delay_ack(body, *, scoped, conversation=None):
        result = await reserve(body, scoped=scoped, conversation=conversation)
        assert result.state == "admitted"
        committed.set()
        await finish.wait()
        return result

    monkeypatch.setattr(call_admission, "reserve", delay_ack)

    async def start_call():
        async with get_db_session():
            return await llm_call_service.create_running_call(
                purpose=None, task_id=None, agent_run_id=None, agent_id=None, llm_id=model.id,
                provider_name="synthetic", provider_code=None, requested_model="synthetic",
                effective_model="synthetic", stream=True, request_body={},
            )

    caller = asyncio.create_task(start_call())
    try:
        await asyncio.wait_for(committed.wait(), 10)
        caller.cancel()
        await asyncio.sleep(0)
        caller.cancel()
        await asyncio.sleep(0)
        assert not caller.done()
        finish.set()
        with pytest.raises(asyncio.CancelledError):
            await asyncio.wait_for(caller, 10)
        trace = await db.scalar(select(LLMCall).where(LLMCall.llm_id == model.id))
        assert trace is not None and trace.status == "cancelled"
        assert await db.get(LLMProviderPermit, trace.id) is None
        assert trace.id not in provider_scheduler.active_call_ids()
    finally:
        finish.set()
        caller.cancel()
        await asyncio.gather(caller, return_exceptions=True)


@pytest.mark.asyncio
async def test_native_physical_admission_rechecks_subscription_policy_after_queuing(runtime, monkeypatch):
    from app.llm import provider_scheduler, subscription_policy
    from app.llm.models import LLMProviderPermit
    from app.llm.provider_models import LLMProvider
    from app.llm.subscription_policy import CHATGPT_CATALOG_CODE, SubscriptionAccessError
    from core.i18n import tr

    assert runtime_binary(RuntimeFeature.SCOPED_CALL_ADMISSION) is not None
    db, model, _, _ = runtime
    acquire = provider_scheduler.acquire_call
    model_id, provider_id = model.id, model.llm_provider_id
    # The physical transaction must read the committed flag, not this cache.
    monkeypatch.setattr(subscription_policy, "_chatgpt_acknowledged", False)

    async def reject_contextual(*_args, **_kwargs):
        pytest.fail("A scoped subscription used contextual Python admission.")

    monkeypatch.setattr(llm_call_service, "_persist_running_call", reject_contextual)

    async def require_subscription(provider_id, limit, priority, **keys):
        async with get_db_session() as editor:
            await editor.execute(update(LLMProvider).where(LLMProvider.id == provider_id).values(
                catalog_code=CHATGPT_CATALOG_CODE, subscription_acknowledged=True, user_id=None))
        return await acquire(provider_id, limit, priority, **keys)

    monkeypatch.setattr(provider_scheduler, "acquire_call", require_subscription)
    with pytest.raises(SubscriptionAccessError) as denied:
        await llm_call_service.create_running_call(
            purpose=None, task_id=None, agent_run_id=None, agent_id=None, llm_id=model_id,
            provider_name="synthetic", provider_code=None, requested_model="synthetic",
            effective_model="synthetic", stream=False, request_body={},
        )
    assert str(denied.value) == await tr("llm_api.errors.subscription_owner_required")
    assert await db.scalar(select(LLMCall.id).where(LLMCall.llm_id == model_id)) is None
    assert await db.scalar(select(LLMProviderPermit.call_id).where(
        LLMProviderPermit.provider_id == provider_id)) is None


@pytest.mark.asyncio
async def test_native_task_admission_rechecks_the_attempt_waits_and_logical_quota(runtime, monkeypatch):
    from app.agent import Agent, Title
    from app.agent.contracts import ChildWaitRequested, ConsoleReceiptRequired, ToolAuthorizationPending
    from app.llm.call_capture import TextCallCapture, text_call_capture
    from app.llm.embedded_runtime import EmbeddedRequestLimitExceeded, EmbeddedTaskInference
    from app.llm.models import LLMProviderPermit
    from app.task import Task, TaskStatus
    from app.task.models import TaskAttempt
    from core.user import UserModel

    assert runtime_binary(RuntimeFeature.SCOPED_CALL_ADMISSION) is not None
    db, model, _, _ = runtime
    requester = UserModel(email="scoped-task@example.test", hashed_password="unused")
    db.add(requester)
    await db.flush()
    agent = Agent(code="scoped-task", user_id=requester.id, first_name="Synthetic", last_name="Task",
                  title_id=await db.scalar(select(Title.id).limit(1)))
    db.add(agent)
    await db.flush()
    lease, run_id = uuid4(), uuid4()
    admitted = {"request_run_id": str(run_id), "driver_code": "rust_task_pilot",
                "model_id": model.id, "model_code": model.code, "reasoning_effort": None}
    task = Task(label="Scoped reservation", objective="<p>Synthetic objective</p>", agent_id=agent.id,
                requester_user_id=requester.id, status=TaskStatus.EXEC, lease_token=lease,
                lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5),
                data={"_agent_run_identity": admitted})
    db.add(task)
    await db.flush()
    attempt = TaskAttempt(task_id=task.id, attempt_number=1, phase="EXEC", worker_id="synthetic",
                          lease_token=lease, data={"agent_run": admitted})
    db.add(attempt)
    await db.commit()
    origin = EmbeddedTaskInference(
        task_id=task.id, attempt_id=attempt.id, agent_id=agent.id, run_id=run_id,
        model_id=model.id, model_code=model.code, request_limit=1,
    )

    async def reject_python(*_args, **_kwargs):
        pytest.fail("Task physical reservation used the contextual Python writer.")

    monkeypatch.setattr(llm_call_service, "_persist_running_call", reject_python)

    async def noop(_event):
        pass

    async def reserve(admission=origin, *, sdk=False):
        capture = TextCallCapture({"prompt": "Synthetic Task request"}, noop, embedded_origin=admission)
        token = text_call_capture.set(capture)
        try:
            async with get_db_session():
                return await llm_call_service.create_running_call(
                    purpose="agent.exec", task_id=task.id, task_attempt_id=attempt.id,
                    agent_run_id=run_id, agent_id=agent.id, llm_id=model.id, provider_name="synthetic",
                    provider_code=None, requested_model=model.code, effective_model=model.llm_name,
                    stream=False, request_body={}, sdk_request=sdk,
                )
        finally:
            text_call_capture.reset(token)

    for status, error in [
        ("waiting_for_children", ChildWaitRequested),
        ("waiting_for_console_receipt", ConsoleReceiptRequired),
        ("waiting_for_authorization", ToolAuthorizationPending),
    ]:
        attempt.data = {"agent_run": admitted, "agent_checkpoint": {"request_run_id": str(run_id), "status": status}}
        await db.commit()
        with pytest.raises(error):
            await reserve()

    attempt.data = {"agent_run": admitted}
    await db.commit()
    with pytest.raises(PermissionError, match="admitted run and model"):
        await reserve(origin.model_copy(update={"model_code": "unadmitted"}))
    with pytest.raises(PermissionError, match="internal Pydantic harness"):
        await reserve(None, sdk=True)
    assert await db.scalar(select(LLMCall.id).where(LLMCall.task_id == task.id)) is None

    call = await reserve()
    assert call.requester_user_id == requester.id and call.user_id == requester.id
    assert await db.get(LLMProviderPermit, call.id) is not None
    await llm_call_service.finalize_call(call.id, trace={})
    await db.execute(update(LLMCall).where(LLMCall.id == call.id).values(deleted_at=datetime.now(timezone.utc)))
    await db.commit()
    with pytest.raises(EmbeddedRequestLimitExceeded):
        await reserve()

    # The internal SDK gets the same execution fence without the external
    # model selector check or the embedded run's physical request quota.
    internal = {**admitted, "driver_code": "internal"}
    task.data = {"_agent_run_identity": internal}
    attempt.data = {"agent_run": internal}
    await db.commit()
    sdk = await reserve(None, sdk=True)
    assert sdk.id != call.id and sdk.task_attempt_id == attempt.id
    await llm_call_service.finalize_call(sdk.id, trace={})
    task.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()
    with pytest.raises(PermissionError, match="no longer active"):
        await reserve(None, sdk=True)
    assert (await db.get(LLMCall, sdk.id)).status == "completed"
    assert await db.get(LLMProviderPermit, sdk.id) is None


@pytest.mark.asyncio
async def test_native_subscription_requires_current_owner_and_rejects_archived_mail_provenance(runtime, monkeypatch):
    from app.agent import Agent, Title
    from app.connection import Connection
    from app.llm.models import LLMProviderPermit
    from app.llm.subscription_policy import MailSubscriptionAccessError, SubscriptionAccessError, llm_execution_scope
    from app.messenger import Message
    from app.task import Task
    from app.llm.tests.test_subscription_policy import _user
    from tests.protocol_tools import protocol_tool

    assert runtime_binary(RuntimeFeature.SCOPED_CALL_ADMISSION) is not None
    db, model, _, _ = runtime
    owner, other = await _user(db, "native-license"), await _user(db, "native-mismatch")
    model.provider.catalog_code = "openai-codex"
    model.provider.user_id = owner.id
    model.provider.subscription_acknowledged = True
    agent = Agent(code="native-license", user_id=owner.id, first_name="Synthetic", last_name="Subscription",
                  title_id=await db.scalar(select(Title.id).limit(1)))
    db.add(agent)
    await db.flush()
    service = await protocol_tool(db, "mail")
    connection = Connection(agent_id=agent.id, service_id=service.id)
    db.add(connection)
    await db.flush()
    message = Message(connection_id=connection.id, service_id=service.id, platform="mail",
                      remote_message_id="synthetic-license-message", direction="inbound", requester_user_id=owner.id)
    db.add(message)
    await db.flush()
    parent = Task(agent_id=agent.id, label="Archived Mail parent", messenger_message_id=message.id)
    db.add(parent)
    await db.flush()
    child = Task(agent_id=agent.id, label="Current Mail descendant", parent_id=parent.id, requester_user_id=owner.id)
    db.add(child)
    parent.soft_delete()
    message.soft_delete()
    await db.commit()

    async def reject_python(*_args, **_kwargs):
        pytest.fail("A physical subscription decision fell back to the Python transaction.")

    monkeypatch.setattr(llm_call_service, "_persist_running_call", reject_python)

    async def reserve():
        async with get_db_session():
            return await llm_call_service.create_running_call(
                purpose=None, task_id=None, agent_run_id=None, agent_id=None, llm_id=model.id,
                provider_name="synthetic", provider_code="openai-codex", requested_model="synthetic",
                effective_model="synthetic", stream=False, request_body={}, is_subscription=True,
                requester_user_id=owner.id,
            )

    with llm_execution_scope(requester_user_id=other.id), pytest.raises(SubscriptionAccessError, match="owner"):
        await reserve()
    with llm_execution_scope(messenger_origin=True), pytest.raises(SubscriptionAccessError, match="Messenger"):
        await reserve()
    with (
        llm_execution_scope(requester_user_id=owner.id, source_kind="task", source_id=str(child.id)),
        pytest.raises(MailSubscriptionAccessError),
    ):
        await reserve()
    assert await db.scalar(select(LLMCall.id).where(LLMCall.llm_id == model.id)) is None
    assert await db.scalar(select(LLMProviderPermit.call_id).where(
        LLMProviderPermit.provider_id == model.llm_provider_id)) is None
    with llm_execution_scope(requester_user_id=owner.id):
        call = await reserve()
    assert call.is_subscription and call.user_id == owner.id
    await llm_call_service.finalize_call(call.id, trace={})


@pytest.mark.asyncio
@pytest.mark.parametrize("kind", ["round", "deep"])
async def test_native_conversation_admission_refences_after_access_check(runtime, monkeypatch, kind):
    from app.agent.contracts import ToolAuthorizationPending
    from app.chat.tests.test_native_facade import _scope
    from app.conversation.models import ConversationRound, ConversationRoundAttempt, DeepSession, DeepSubmission
    from app.llm import call_admission
    from app.llm.call_capture import TextCallCapture, text_call_capture
    from app.llm.embedded_runtime import EmbeddedDeepInference, EmbeddedRoundInference
    from app.llm.models import LLMProviderPermit
    from app.messenger import Message, create_internal_room
    from core.util import get_encryption_service

    assert runtime_binary(RuntimeFeature.CONVERSATION_CHECKPOINT_CODEC) is not None
    db, model, _, _ = runtime
    agent, requester, _ = await _scope(db)
    await db.commit()
    room = await create_internal_room(actor_user_id=requester.id, agent_id=agent.id)
    assert room is not None
    lease, claimed = uuid4(), uuid4()
    expires = datetime.now(timezone.utc) + timedelta(minutes=5)
    binding = {"model_id": model.id, "model_code": model.code, "reasoning_effort": None, "request_limit": 1}
    round_id = None
    if kind == "round":
        round_id = uuid4()
        db.add(ConversationRound(id=round_id, room_id=room.id, status="RUNNING", driver_code="claude_embedded",
                                 lease_token=lease, lease_expires_at=expires, requester_user_id=requester.id))
        await db.flush()
        db.add(ConversationRoundAttempt(id=claimed, round_id=round_id, attempt_number=1, worker_id="synthetic",
                                        lease_token=lease, inference_admission=binding))
        origin = EmbeddedRoundInference(round_id=round_id, run_id=round_id, attempt_id=claimed, audio=False,
                                         agent_id=agent.id, model_id=model.id, model_code=model.code, request_limit=1,
                                         driver_code="claude_embedded")
        update_attempt = update(ConversationRound).where(ConversationRound.id == round_id)
        stop = update_attempt.values(status="PAUSED")
    else:
        message = Message(connection_id=room.connection_id, platform="internal", direction="inbound",
                          remote_message_id="deep-physical-admission", messenger_room_id=room.id,
                          requester_user_id=requester.id)
        session = DeepSession(room_id=room.id, requester_user_id=requester.id, agent_id=agent.id,
                              driver_code="claude_embedded", target={})
        db.add_all([message, session])
        await db.flush()
        db.add(DeepSubmission(id=claimed, session_id=session.id, message_id=message.id, state="running",
                              lease_token=lease, lease_until=expires, inference_admission={**binding, "claim": str(lease)}))
        origin = EmbeddedDeepInference(session_id=session.id, run_id=claimed, attempt_id=lease,
                                       agent_id=agent.id, model_id=model.id, model_code=model.code, request_limit=1)
        update_attempt = update(DeepSubmission).where(DeepSubmission.id == claimed)
        stop = update_attempt.values(stop_requested=True)
    await db.commit()

    checked = []

    async def accept_after_stop(_origin, raw):
        checked.append(json.loads(raw)["kind"])
        # A previous positive ACL result must not admit an invalidated lease.
        # This update must complete while the ACL bridge is running.
        async with get_db_session() as editor:
            await editor.execute(stop)

    async def reject_python(*_args, **_kwargs):
        pytest.fail("A scoped conversation used the contextual Python writer.")

    monkeypatch.setattr(llm_call_service, "_persist_running_call", reject_python)

    async def noop(_event):
        pass

    async def reserve(origin):
        token = text_call_capture.set(TextCallCapture({"prompt": "Synthetic"}, noop, embedded_origin=origin))
        try:
            async with get_db_session():
                return await llm_call_service.create_running_call(
                    purpose=origin.purpose, task_id=None, agent_run_id=None, conversation_round_id=round_id,
                    agent_id=agent.id, llm_id=model.id, provider_name="synthetic", provider_code=None,
                    requested_model=model.code, effective_model=model.llm_name, stream=True, request_body={},
                )
        finally:
            text_call_capture.reset(token)

    if kind == "round":
        # A live attempt with no authorized input does not reserve anything.
        with pytest.raises(PermissionError, match="contact authorization"):
            await reserve(origin)
        assert await db.scalar(select(LLMCall.id).where(LLMCall.llm_id == model.id)) is None
        # This scenario deliberately injects an external ACL callback so the
        # lease can be revoked while the callback is in flight.
        monkeypatch.setattr("app.messenger.native_contact_catalog", lambda: None)

    async def accept_scope(_origin, raw):
        assert "checkpoint" not in json.loads(raw), "The native lane sent ciphertext to the access callback."

    monkeypatch.setattr(call_admission, "_check_conversation_access", accept_scope)
    record = get_encryption_service().encrypt('{"checkpoint":{"status":"waiting_for_authorization"}}')
    await db.execute(update_attempt.values(encrypted_checkpoint=record))
    await db.commit()
    with pytest.raises(ToolAuthorizationPending):
        await reserve(origin)
    await db.execute(update_attempt.values(encrypted_checkpoint=record[1:]))
    await db.commit()
    with pytest.raises(PermissionError, match="encrypted conversation checkpoint is invalid"):
        await reserve(origin)
    await db.execute(update_attempt.values(encrypted_checkpoint=None))
    await db.commit()

    monkeypatch.setattr(call_admission, "_check_conversation_access", accept_after_stop)
    with pytest.raises(PermissionError, match="admitted"):
        await reserve(origin.model_copy(update={"request_limit": 2}))
    assert not checked
    async with asyncio.timeout(10):
        with pytest.raises(PermissionError, match="no longer active"):
            await reserve(origin)
    assert checked == [kind]
    assert await db.scalar(select(LLMCall.id).where(LLMCall.llm_id == model.id)) is None
    assert await db.scalar(select(LLMProviderPermit.call_id).where(
        LLMProviderPermit.provider_id == model.llm_provider_id)) is None


@pytest.mark.asyncio
@pytest.mark.parametrize("source_kind", ["human", "inherited_peer"])
async def test_round_provider_permit_rechecks_canonical_contact_without_python(runtime, monkeypatch, source_kind):
    from app.agent.models import Agent
    from app.chat.tests.test_native_facade import _scope
    from app.connection import Connection
    from app.connection.models import ConnectionParam
    from app.conversation.models import ConversationRound, ConversationRoundAttempt, ConversationRoundMessage
    from app.llm import call_admission
    from app.llm.call_capture import TextCallCapture, text_call_capture
    from app.llm.embedded_runtime import EmbeddedRoundInference
    from app.llm.models import LLMProviderPermit
    from app.messenger import Message, MessengerUser, create_internal_room
    from app.services import ServiceModel
    from core.util import get_encryption_service

    db, model, _, _ = runtime
    agent, requester, new_manager = await _scope(db)
    await db.commit()
    room = await create_internal_room(actor_user_id=requester.id, agent_id=agent.id)
    assert room is not None
    connection = await db.get(Connection, room.connection_id)
    tool = None
    requester_id = requester.id if source_kind == "human" else None
    if source_kind == "human":
        identity = await db.scalar(select(MessengerUser).where(
            MessengerUser.service_id == connection.service_id, MessengerUser.galaris_user_id == requester.id,
        ))
    else:
        identity = MessengerUser(service_id=connection.service_id, external_id="synthetic-inherited-account")
        peer = Agent(user_id=new_manager.id, title_id=agent.title_id, first_name="Synthetic", last_name="Sender",
                     code=f"synthetic-inherited-llm-{uuid4().hex[:12]}")
        db.add_all([identity, peer])
        await db.flush()
        peer_connection = Connection(agent_id=peer.id, service_id=connection.service_id, active=True)
        db.add(peer_connection)
        await db.flush()
        param = "synthetic_contact_account"
        db.add_all([
            ConnectionParam(connection_id=connection.id, param_name=param, param_value="recipient"),
            ConnectionParam(connection_id=peer_connection.id, param_name="services.management_scope", param_value="all"),
        ])
        tool = await db.get(ServiceModel, connection.service_id)
        assert tool is not None
        tool.messenger_config = {"service": "internal", "param_map": {"user_id": param}}
        tool.connection_schema = {"params": {param: {"type": "password", "required": False}}}
        tool.global_params = {param: {"value": get_encryption_service().encrypt(identity.external_id)}}
    assert identity is not None
    round_id, lease, attempt = uuid4(), uuid4(), uuid4()
    message = Message(
        connection_id=connection.id, service_id=connection.service_id, platform="internal", direction="inbound",
        remote_message_id="synthetic-native-contact", messenger_room_id=room.id,
        user_id=identity.external_id, messenger_user_id=identity.id, requester_user_id=requester_id,
    )
    db.add_all([message, ConversationRound(
        id=round_id, room_id=room.id, status="RUNNING", driver_code="internal", lease_token=lease,
        lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5), requester_user_id=requester_id,
    )])
    await db.flush()
    db.add_all([
        ConversationRoundMessage(round_id=round_id, message_id=message.id, role="input", sequence=1),
        ConversationRoundAttempt(id=attempt, round_id=round_id, attempt_number=1, worker_id="synthetic",
                                 lease_token=lease, inference_admission={
                                     "model_id": model.id, "model_code": model.code, "reasoning_effort": None,
                                     "request_limit": 3,
                                 }),
    ])
    await db.commit()

    def forbid_python(*_args):
        pytest.fail("The canonical Chat contact went through the Python ACL callback.")

    monkeypatch.setattr(call_admission, "_check_conversation_access", forbid_python)
    origin = EmbeddedRoundInference(round_id=round_id, run_id=round_id, attempt_id=attempt, audio=False,
                                   agent_id=agent.id, model_id=model.id, model_code=model.code, request_limit=3,
                                   driver_code="internal")

    async def noop(_event):
        pass

    async def reserve():
        token = text_call_capture.set(TextCallCapture({"prompt": "Synthetic"}, noop, embedded_origin=origin))
        try:
            async with get_db_session():
                return await llm_call_service.create_running_call(
                    purpose=origin.purpose, task_id=None, agent_run_id=None, conversation_round_id=round_id,
                    agent_id=agent.id, llm_id=model.id, provider_name="synthetic", provider_code=None,
                    requested_model=model.code, effective_model=model.llm_name, stream=True, request_body={},
                )
        finally:
            text_call_capture.reset(token)

    first = await reserve()
    assert first.requester_user_id == requester_id
    await llm_call_service.finalize_call(first.id, trace={})
    if tool is None:
        agent.user_id = new_manager.id
    else:
        tool.global_params = {param: {"value": get_encryption_service().encrypt("replacement-account")}}
    await db.commit()
    with pytest.raises(PermissionError, match="contact authorization"):
        await reserve()
    assert list(await db.scalars(select(LLMCall.id).where(LLMCall.conversation_round_id == round_id))) == [first.id]
    assert await db.scalar(select(LLMProviderPermit.call_id).where(
        LLMProviderPermit.provider_id == model.llm_provider_id)) is None


@pytest.mark.asyncio
async def test_native_admission_freezes_one_identity_and_projects_queued_work(runtime, monkeypatch):
    from app.llm.subscription_policy import LLMExecutionAuthority

    assert runtime_binary(RuntimeFeature.INFERENCE_ADMISSION) is not None
    _, llm, requests, _ = runtime

    async def reject_orm(*_args, **_kwargs):
        pytest.fail("The autonomous admission used an ORM write or projection.")

    for operation in ("create", "read", "pending_admissions"):
        monkeypatch.setattr(store, operation, reject_orm)
    key = uuid4()
    request = request_for(llm).model_copy(update={"deadline_seconds": 300.0, "system_prompt": ""})
    assert await asyncio.gather(*(prepare_inference(request, inference_id=key) for _ in range(2))) == [key] * 2
    prepared = await read_inference(key)
    assert prepared.status == "prepared" and len(prepared.attempts) == 1
    with pytest.raises(ValueError, match="identity"):
        await prepare_inference(request.model_copy(update={"prompt": "Different synthetic prompt"}), inference_id=key)
    assert (await read_inference(key)) == prepared

    authority = LLMExecutionAuthority(source_kind="synthetic", source_id="mail-run", messenger_origin=True)
    queued = await lifecycle.create(request, inference_id=None, authority=authority, prepared=False)
    # Historic rows can omit a default. Verify without rewriting the existing
    # request or allowing an identity to acquire a different authority.
    async with get_db_session() as writer:
        await writer.execute(text("UPDATE llm_inferences SET request = request - 'system_prompt' WHERE id = :key"),
                             {"key": queued})
    assert await lifecycle.create(request, inference_id=queued, authority=authority, prepared=False) == queued
    with pytest.raises(ValueError, match="identity"):
        await lifecycle.create(request, inference_id=queued, authority=None, prepared=False)
    [next_job] = await reader.pending(())
    queued_snapshot = await read_inference(queued)
    assert next_job.id == queued and next_job.provider_id == llm.llm_provider_id
    assert next_job.limit == 1
    assert next_job.deadline_at == queued_snapshot.deadline_at
    assert next_job.context.owner == 'source:["synthetic","mail-run"]'
    assert await reader.pending((queued,)) == []
    assert requests == []


@pytest.mark.asyncio
async def test_native_permit_maintenance_renews_running_calls_and_reaps_only_terminal_ones(runtime):
    from app.llm.models import LLMProviderPermit
    from app.llm.provider_permits import subscribe

    assert runtime_binary(RuntimeFeature.INFERENCE_ADMISSION) is not None
    db, llm, _, _ = runtime
    call = await llm_call_service.create_running_call(
        purpose=None, task_id=None, agent_run_id=None, agent_id=None, llm_id=llm.id,
        provider_name="synthetic", provider_code=None, requested_model="synthetic",
        effective_model="synthetic", stream=True, request_body={},
    )
    past = datetime.now(timezone.utc) - timedelta(minutes=5)

    async def expire():
        await db.execute(update(LLMProviderPermit).where(LLMProviderPermit.call_id == call.id).values(expires_at=past))
        await db.commit()

    async def permit():
        async with get_db_session() as check:
            return await check.get(LLMProviderPermit, call.id)

    try:
        await expire()
        await lifecycle.recover_expired()
        assert (await permit()).expires_at == past
        assert await lifecycle.renew_provider_permits([call.id])
        assert (await permit()).expires_at > datetime.now(timezone.utc)
        await expire()
        await db.execute(update(LLMCall).where(LLMCall.id == call.id).values(status="cancelled"))
        await db.commit()
        assert await lifecycle.renew_provider_permits([call.id])
        assert (await permit()).expires_at == past
        with subscribe(db.get_bind().engine, llm.llm_provider_id) as released:
            await asyncio.wait_for(released.wait(), 5)
            released.clear()
            await lifecycle.recover_expired()
            await asyncio.wait_for(released.wait(), 5)
        assert await permit() is None
    finally:
        await llm_call_service.finalize_call(call.id, trace={}, status="cancelled")


@pytest.mark.asyncio
async def test_native_call_settlement_fences_progress_and_releases_capacity_after_commit(runtime, monkeypatch):
    from unittest.mock import AsyncMock

    from app.llm.models import LLMProviderPermit
    from app.llm.provider_permits import subscribe
    from core.database import NativePostgresError

    assert runtime_binary(RuntimeFeature.PHYSICAL_CALL_LIFECYCLE) is not None
    db, llm, _, _ = runtime
    call = await llm_call_service.create_running_call(
        purpose=None, task_id=None, agent_run_id=None, agent_id=None, llm_id=llm.id,
        provider_name="synthetic", provider_code=None, requested_model="synthetic",
        effective_model="synthetic", stream=True, request_body={},
    )
    emit = AsyncMock()
    monkeypatch.setattr(llm_call_service.websocket, "emit", emit)

    def reject_orm():
        pytest.fail("The call used the old independent ORM writer.")

    monkeypatch.setattr(llm_call_service, "AsyncSessionLocal", reject_orm)
    await llm_call_service.record_provider_receipt(call.id, "first-provider-receipt")
    await llm_call_service.record_provider_receipt(call.id, "duplicate-provider-receipt")
    await llm_call_service.update_running_call(call.id, trace={"response_text": "Partial", "usage": {"cost": .5}})
    first_progress = emit.await_args.args[2]
    assert first_progress["response_text"] == {"append": "Partial"}
    assert first_progress["upstream_request_id"] == "first-provider-receipt"
    await llm_call_service.update_running_call(call.id, trace={"response_text": "Partial text"})
    second_progress = emit.await_args.args[2]
    assert second_progress["base_updated_at"] == first_progress["updated_at"]
    assert second_progress["response_text"] == {"append": " text"}

    with subscribe(db.get_bind().engine, llm.llm_provider_id) as released:
        await asyncio.wait_for(released.wait(), 5)
        released.clear()
        # A failed trace write may not release the reserved provider place.
        with pytest.raises(NativePostgresError):
            await llm_call_service.finalize_call(call.id, trace={}, effective_model="x" * 301)
        async with get_db_session() as checker:
            assert (await checker.get(LLMCall, call.id)).status == "running"
            assert await checker.get(LLMProviderPermit, call.id) is not None
        assert not released.is_set()

        await llm_call_service.finalize_call(call.id, trace={"response_text": "Final"})
        await asyncio.wait_for(released.wait(), 5)
        async with get_db_session() as checker:
            assert await checker.get(LLMProviderPermit, call.id) is None
            saved = await checker.get(LLMCall, call.id)
            assert saved.status == "completed" and saved.response_text == "Final"
            assert saved.cost == .5
            completed_at = saved.completed_at

    emit.reset_mock()
    await asyncio.gather(
        llm_call_service.update_running_call(call.id, trace={"response_text": "Late partial"}),
        llm_call_service.finalize_call(call.id, trace={"usage": {"cost": .9}}),
        llm_call_service.record_provider_receipt(call.id, "late-receipt"),
    )
    async with get_db_session() as checker:
        saved = await checker.get(LLMCall, call.id)
        assert saved.completed_at == completed_at and saved.cost == .5
        assert saved.response_text == "Final" and saved.upstream_request_id == "first-provider-receipt"
    emit.assert_not_awaited()


@pytest.mark.asyncio
async def test_native_incident_failure_keeps_the_call_and_releases_capacity(runtime, monkeypatch):
    from unittest.mock import Mock

    from app.incident.models import FailureIncident, FailurePattern
    from app.llm import call_lifecycle
    from app.llm.models import LLMProviderPermit
    from app.llm.provider_permits import subscribe

    assert runtime_binary(RuntimeFeature.PHYSICAL_CALL_INCIDENTS) is not None
    db, llm, _, _ = runtime
    call = await llm_call_service.create_running_call(
        purpose=None, task_id=None, agent_run_id=None, agent_id=None, llm_id=llm.id,
        provider_name="synthetic", provider_code=None, requested_model="synthetic",
        effective_model="synthetic", stream=True, request_body={},
    )
    prepare = call_lifecycle.prepare_native_failure
    fingerprints = []

    def malformed_incident(event, previous_trace=None):
        body = prepare(event, previous_trace)
        assert body is not None
        fingerprints.append(body["fingerprint"])
        body["event"]["agent_id"] = 2_147_483_647  # absent FK, after the pattern write
        return body

    warning = Mock()
    monkeypatch.setattr(call_lifecycle, "prepare_native_failure", malformed_incident)
    monkeypatch.setattr(call_lifecycle, "logger", Mock(error=warning))
    with subscribe(db.get_bind().engine, llm.llm_provider_id) as released:
        await asyncio.wait_for(released.wait(), 5)
        released.clear()
        await llm_call_service.finalize_call(call.id, trace={"usage": {"cost": .5}},
                                             status="error", error="Synthetic provider error")
        await asyncio.wait_for(released.wait(), 5)
    assert len(fingerprints) == 1
    warning.assert_called_once()
    async with get_db_session() as checker:
        saved = await checker.get(LLMCall, call.id)
        assert saved.status == "error" and saved.error == "Synthetic provider error" and saved.cost == .5
        assert await checker.get(LLMProviderPermit, call.id) is None
        assert await checker.scalar(select(FailureIncident.id).where(FailureIncident.llm_call_id == call.id)) is None
        assert await checker.scalar(select(FailurePattern.id).where(FailurePattern.fingerprint == fingerprints[0])) is None


@pytest.mark.asyncio
async def test_cancelled_native_image_call_frees_provider_capacity(runtime, monkeypatch):
    import base64
    from io import BytesIO
    import httpx
    from PIL import Image
    from app.llm import LLMProvider, image_generation_service

    db, llm, _, _ = runtime
    provider = await db.get(LLMProvider, llm.llm_provider_id)
    provider.catalog_code = "openai-api"
    provider.max_concurrent_calls = 1
    llm.llm_name = "gpt-image-1"
    await db.commit()
    output = BytesIO()
    Image.new("RGB", (8, 8), "white").save(output, format="PNG")
    image = output.getvalue()
    entered = asyncio.Event()
    finish = asyncio.Event()

    async def reply(request):
        assert request.url.path.endswith("/images/generations")
        entered.set()
        await finish.wait()
        return httpx.Response(200, json={"data": [{"b64_json": base64.b64encode(image).decode()}]})

    monkeypatch.setattr(httpx, "AsyncClient", lambda **kwargs: AsyncClient(
        **kwargs, transport=httpx.MockTransport(reply),
    ))

    async def generate():
        async with get_db_session():
            return await image_generation_service.generate_image_native(
                llm.code, "Synthetic white square", [], width=1024, height=1024,
            )

    first = asyncio.create_task(generate())
    try:
        await asyncio.wait_for(entered.wait(), 5)
        first.cancel()
        with pytest.raises(asyncio.CancelledError):
            await first
        async with get_db_session() as reader:
            call = await reader.scalar(select(LLMCall).where(LLMCall.llm_id == llm.id))
            assert call.status == "cancelled"
        finish.set()
        assert await asyncio.wait_for(generate(), 5) == (image, "image/png")
    finally:
        finish.set()
        first.cancel()
        await asyncio.gather(first, return_exceptions=True)


@pytest.mark.asyncio
async def test_voice_transcription_uses_reserved_capacity_and_cancellation_frees_it(runtime, monkeypatch):
    import httpx
    from app.llm import llm_provider_service, profile_service, transcription_service
    from app.llm.profile_models import LlmProfile
    from app.llm.provider_schemas import LLMProviderUpdate

    db, llm, requests, mode = runtime
    profile = await db.get(LlmProfile, await profile_service.get_current_profile_id())
    profile.transcription_llm_id = llm.id
    llm.service_capabilities = ["chat", "transcription"]
    llm.input_audio = True
    await db.commit()
    await llm_provider_service.update_provider(llm.llm_provider_id, LLMProviderUpdate(max_concurrent_calls=3))
    mode.update(gate=asyncio.Event(), concurrent=True)
    first = await start_inference(request_for(llm))
    stream = stream_inference(first)
    await asyncio.wait_for(anext(stream), 10)
    entered = asyncio.Event()
    finish_audio = asyncio.Event()
    audio_calls = 0

    async def reply(request):
        nonlocal audio_calls
        assert request.url.path.endswith("/audio/transcriptions")
        audio_calls += 1
        entered.set()
        await finish_audio.wait()
        return httpx.Response(200, json={"text": "Synthetic transcript"})

    monkeypatch.setattr(httpx, "AsyncClient", lambda **kwargs: AsyncClient(
        **kwargs, transport=httpx.MockTransport(reply),
    ))

    async def transcribe(voice_dialogue):
        async with get_db_session():
            return await transcription_service.transcribe_audio(
                b"synthetic audio bytes", voice_dialogue=voice_dialogue,
            )

    ordinary = asyncio.create_task(transcribe(False))
    voice = asyncio.create_task(transcribe(True))
    try:
        # The background place is occupied; live STT must still start while a
        # file transcription waits, even before a conversation round exists.
        await asyncio.wait_for(entered.wait(), 5)
        assert not ordinary.done() and audio_calls == 1
        voice.cancel()
        with pytest.raises(asyncio.CancelledError):
            await voice
        async with get_db_session() as reader:
            call = await reader.scalar(select(LLMCall).where(LLMCall.purpose == "audio.transcription"))
            assert call.status == "cancelled"
        finish_audio.set()
        assert await asyncio.wait_for(transcribe(True), 5) == "Synthetic transcript"
        assert not ordinary.done() and audio_calls == 2
        mode["gate"].set()
        await state(first, "completed")
        assert await asyncio.wait_for(ordinary, 5) == "Synthetic transcript"
        assert audio_calls == 3 and len(requests) == 1
    finally:
        finish_audio.set()
        mode["gate"].set()
        ordinary.cancel()
        voice.cancel()
        await asyncio.gather(ordinary, voice, return_exceptions=True)
        await stream.aclose()


@pytest.mark.asyncio
async def test_provider_limit_is_shared_by_models_and_native_calls(runtime):
    from app.llm import LLM, llm_provider_service
    from app.llm.provider_schemas import LLMProviderUpdate
    from app.llm.facade import run_text_inference

    db, llm, requests, mode = runtime
    mode.update(gate=asyncio.Event(), concurrent=True)
    await llm_provider_service.update_provider(llm.llm_provider_id, LLMProviderUpdate(max_concurrent_calls=1))
    alternate = LLM(llm_provider_id=llm.llm_provider_id, code=f"alternate-{uuid4()}",
                    label="Synthetic alternate model", llm_name="synthetic-alternate")
    db.add(alternate)
    await db.commit()
    first = await start_inference(request_for(llm))
    first_stream = stream_inference(first)
    await asyncio.wait_for(anext(first_stream), 10)
    second = await start_inference(request_for(llm).model_copy(update={"llm_id": alternate.id}))

    async def native():
        async with get_db_session():
            return await run_text_inference(request_for(llm))

    direct = asyncio.create_task(native())
    try:
        await asyncio.sleep(0.15)
        waiting = await read_inference(second)
        assert waiting.status == "queued"
        assert waiting.attempts[0].started_at is None
        assert waiting.attempts[0].call_ids == []
        assert len(requests) == 1 and not direct.done()
        # Raising the limit to unlimited wakes both paths without restarting.
        await llm_provider_service.update_provider(llm.llm_provider_id, LLMProviderUpdate(max_concurrent_calls=0))
        async with asyncio.timeout(10):
            while len(requests) < 3:
                await asyncio.sleep(0.02)
        mode["gate"].set()
        await state(first, "completed")
        await state(second, "completed")
        assert (await direct).success
        assert len(requests) == 3
    finally:
        mode["gate"].set()
        direct.cancel()
        await asyncio.gather(direct, return_exceptions=True)
        await first_stream.aclose()


@pytest.mark.asyncio
@pytest.mark.parametrize("action", ["stop", "pause", "expire"])
async def test_queued_inference_controls_never_start_the_provider(runtime, action):
    from app.llm import llm_provider_service
    from app.llm.provider_schemas import LLMProviderUpdate

    _, llm, requests, mode = runtime
    mode.update(gate=asyncio.Event(), concurrent=True)
    await llm_provider_service.update_provider(llm.llm_provider_id, LLMProviderUpdate(max_concurrent_calls=1))
    active = await start_inference(request_for(llm))
    stream = stream_inference(active)
    await asyncio.wait_for(anext(stream), 10)
    request = request_for(llm).model_copy(update={"deadline_seconds": 0.2 if action == "expire" else None})
    queued = await start_inference(request)
    try:
        if action != "expire":
            await control_inference(queued, action)
        expected = {"stop": "stopped", "pause": "paused", "expire": "failed"}[action]
        saved = await state(queued, expected)
        assert saved.attempts[-1].started_at is None
        assert saved.attempts[-1].call_ids == []
        events = [event async for event in stream_inference(queued)]
        assert [event.kind for event in events] == ["result"]
        mode["gate"].set()
        await state(active, "completed")
        assert len(requests) == 1
        successor = await start_inference(request_for(llm))
        await state(successor, "completed")
        assert len(requests) == 2
    finally:
        mode["gate"].set()
        await stream.aclose()


@pytest.mark.asyncio
async def test_prepared_inference_starts_once_and_commands_use_expected_revision(runtime, monkeypatch):
    assert runtime_binary(RuntimeFeature.INFERENCE_LIFECYCLE) is not None

    async def reject_python_lifecycle(*_args, **_kwargs):
        pytest.fail("The autonomous worker used the legacy lifecycle transaction.")

    for name in ("command", "claim", "heartbeat", "finish", "execution_authority"):
        monkeypatch.setattr(store, name, reject_python_lifecycle)

    _, llm, requests, _ = runtime
    key = uuid4()
    request = request_for(llm)
    assert await prepare_inference(request, inference_id=key) == key
    assert await prepare_inference(request, inference_id=key) == key
    prepared = await read_inference(key)
    assert prepared.status == "prepared" and prepared.revision == 1
    assert requests == []
    command_id = uuid4()
    receipts = await asyncio.gather(*(control_inference(key, "start", command_id=command_id,
        expected_revision=prepared.revision) for _ in range(2)))
    assert receipts[0] == receipts[1]
    completed = await state(key, "completed")
    assert len(requests) == 1 and len(completed.attempts) == 1
    assert await control_inference(key, "start", command_id=command_id,
        expected_revision=prepared.revision) == receipts[0]
    with pytest.raises(ValueError, match="revision changed"):
        await control_inference(key, "replay", expected_revision=prepared.revision)
    with pytest.raises(ValueError, match="identity"):
        await control_inference(key, "start", command_id=command_id,
            expected_revision=completed.revision)
    replay = await control_inference(key, "replay", expected_revision=completed.revision)
    await state(replay.replay_id, "completed")
    assert len(requests) == 2

    prepared_ids = [await prepare_inference(request) for _ in range(2)]
    shared = uuid4()
    contenders = await asyncio.gather(*(
        control_inference(other, "pause", command_id=shared) for other in prepared_ids
    ), return_exceptions=True)
    refused, = [item for item in contenders if isinstance(item, ValueError)]
    assert "identity" in str(refused)
    statuses = sorted([snapshot.status for snapshot in await asyncio.gather(*(
        read_inference(other) for other in prepared_ids
    ))])
    assert statuses == ["paused", "prepared"] and len(requests) == 2


@pytest.mark.asyncio
@pytest.mark.parametrize("phase", ["prepared", "running", "paused"])
async def test_global_inference_deadline_survives_wait_and_pause(runtime, monkeypatch, phase):
    _, llm, requests, mode = runtime
    mode["gate"] = asyncio.Event()
    monkeypatch.setattr(execution, "HEARTBEAT_SECONDS", 0.02)
    request = request_for(llm).model_copy(update={"deadline_seconds": 30.0})
    key = await prepare_inference(request) if phase == "prepared" else await start_inference(request)
    if phase != "prepared":
        stream = stream_inference(key)
        await anext(stream)
        await stream.aclose()
    if phase == "paused":
        await control_inference(key, "pause")
        paused = await state(key, "paused")
    async with get_db_session() as db:
        operation = await db.scalar(select(LLMInference).where(LLMInference.id == key).with_for_update())
        operation.deadline_at -= timedelta(seconds=60)
    if phase == "paused":
        with pytest.raises(ValueError, match="deadline expired"):
            await control_inference(key, "resume", expected_revision=paused.revision)
        snapshot = await read_inference(key)
        assert snapshot.status == "paused" and snapshot.attempts == paused.attempts
    else:
        if phase == "prepared":
            await control_inference(key, "start")
        snapshot = await state(key, "failed")
        assert snapshot.attempts[-1].result.metadata["deadline_exceeded"] is True
        events = [event async for event in stream_inference(key)]
        assert sum(event.kind == "result" for event in events) == 1
        assert events[-1].result.success is False
        if phase == "running":
            assert snapshot.attempts[-1].result.messages[0].content == "Je réfléchis."
    assert len(requests) == (0 if phase == "prepared" else 1)


@pytest.mark.asyncio
@pytest.mark.parametrize("native_protocol", [False, True])
async def test_pause_silent_provider_resume_and_replay_keep_attempts_and_accounting(runtime, native_protocol):
    db, llm, requests, mode = runtime
    mode["gate"] = asyncio.Event()
    request = request_for(llm)
    if native_protocol:
        from app.llm.contracts import ProtocolInferenceRequest

        request = ProtocolInferenceRequest(
            llm_id=llm.id, prompt=request.prompt, purpose=request.purpose,
            protocol="chat", body={"model": llm.code, "stream": True,
                "messages": [{"role": "user", "content": request.prompt}]},
        )
    key = await start_inference(request)
    stream = stream_inference(key)
    first = await asyncio.wait_for(anext(stream), 10)
    assert first.message.content == "Je réfléchis."
    command_id = uuid4()
    await control_inference(key, "pause", command_id=command_id)
    paused = await state(key, "paused")
    receipt = await control_inference(key, "pause", command_id=command_id)
    assert receipt.applied_at is not None
    tail = [event async for event in stream]
    assert tail[-1].kind == "result" and not tail[-1].result.success
    assert [event.kind for event in tail].count("result") == 1
    assert paused.attempts[0].result.messages[0].content == "Je réfléchis."
    assert len(requests) == 1

    mode["gate"].set()
    resume_id = uuid4()
    await control_inference(key, "resume", command_id=resume_id)
    await control_inference(key, "resume", command_id=resume_id)
    completed = await state(key, "completed")
    assert len(completed.attempts) == 2
    assert completed.attempts[0] == paused.attempts[0]
    assert completed.attempts[1].result.result == "Bonjour !"
    events = [event async for event in stream_inference(key)]
    assert [event.kind for event in events].count("result") == 1
    assert events[-1].kind == "result"
    assert len(requests) == 2
    assert requests[0]["messages"] == requests[1]["messages"]
    calls = list(await db.scalars(select(LLMCall)))
    assert completed.cost == pytest.approx(sum(call.cost for call in calls))

    replay_command = uuid4()
    replay = await control_inference(key, "replay", command_id=replay_command)
    assert (
        await control_inference(key, "replay", command_id=replay_command)
    ).replay_id == replay.replay_id
    repeated = await state(replay.replay_id, "completed")
    assert repeated.replay_of_id == key
    assert await read_inference(key) == completed
    assert len(requests) == 3


@pytest.mark.asyncio
async def test_commits_wake_every_reader_even_between_read_and_wait(runtime, monkeypatch):
    _, llm, _, mode = runtime
    mode["gate"] = asyncio.Event()
    monkeypatch.setattr(notifications, "RECONCILE_SECONDS", 60.0)
    key = await start_inference(request_for(llm))
    stream = stream_inference(key)
    first = await anext(stream)
    async with get_db_session() as db:
        attempt = await db.get(LLMInferenceAttempt, first.attempt_id)
        owner = InferenceOwner(key, attempt.id, attempt.lease_token)

    second = stream_inference(key, after_sequence=first.sequence)
    empty_reads = 0
    both_read = asyncio.Event()
    release = asyncio.Event()
    original = reader.messages

    async def read_then_pause(*args, **kwargs):
        nonlocal empty_reads
        attempt_id, status, batch = await original(*args, **kwargs)
        if not batch and empty_reads < 2:
            empty_reads += 1
            if empty_reads == 2:
                both_read.set()
            await release.wait()
        return attempt_id, status, batch

    monkeypatch.setattr(reader, "messages", read_then_pause)
    consumers = [asyncio.create_task(anext(reader)) for reader in (stream, second)]
    try:
        await asyncio.wait_for(both_read.wait(), 5)
        token = inference_owner.set(owner)
        try:
            async with get_db_session():
                await append_events(first.call_id, [{"kind": "message", "message":
                    first.message.model_copy(update={"content": "Committed during read"}).model_dump(mode="json"),
                }])
        finally:
            inference_owner.reset(token)
        release.set()
        received = await asyncio.wait_for(asyncio.gather(*consumers), 5)
        assert [item.message.content for item in received] == ["Committed during read"] * 2
        await stream.aclose()
        # Closing one subscriber must neither stop the provider nor detach the other.
        terminal = asyncio.create_task(anext(second))
        await control_inference(key, "stop")
        assert (await asyncio.wait_for(terminal, 5)).kind == "result"
    finally:
        release.set()
        for consumer in consumers:
            consumer.cancel()
        await asyncio.gather(*consumers, return_exceptions=True)
        await stream.aclose()
        await second.aclose()
    assert ("messages", key) not in notifications._subscribers


@pytest.mark.asyncio
async def test_silent_provider_commands_do_not_wait_for_heartbeat(runtime, monkeypatch):
    _, llm, _, mode = runtime
    mode["gate"] = asyncio.Event()
    monkeypatch.setattr(execution, "HEARTBEAT_SECONDS", 60.0)
    key = await start_inference(request_for(llm))
    stream = stream_inference(key)
    await anext(stream)
    try:
        async with asyncio.timeout(5):
            await control_inference(key, "pause")
            await state(key, "paused")
            await control_inference(key, "resume")
            await state(key, "running")
            await control_inference(key, "stop")
            await state(key, "stopped")
    finally:
        await stream.aclose()


@pytest.mark.asyncio
async def test_call_stop_preserves_trace_is_scoped_and_never_stops_a_new_attempt(runtime):
    _, llm, requests, mode = runtime
    mode["gate"] = asyncio.Event()
    key = await start_inference(request_for(llm))
    stream = stream_inference(key)
    first = await anext(stream)
    try:
        async with get_db_session():
            assert not await llm_call_service.stop_call(first.call_id, agent_ids=frozenset())
        assert (await read_inference(key)).status == "running"
        await control_inference(key, "pause")
        await state(key, "paused")
        await control_inference(key, "resume")
        second_stream = stream_inference(key)
        second = await anext(second_stream)
        try:
            async with get_db_session():
                assert await llm_call_service.stop_call(first.call_id)
            assert (await read_inference(key)).status == "running"
            async with get_db_session():
                assert await llm_call_service.stop_call(second.call_id)
            stopped = await state(key, "stopped")
            async with get_db_session():
                assert await llm_call_service.stop_call(second.call_id)
                call = await llm_call_service.get_call(second.call_id)
                assert call.status == "cancelled"
                assert call.completed_at is not None
                assert call.inference_attempt_id == second.attempt_id
                assert (await read_inference_result(second.call_id)).success is False
            assert (await read_inference(key)) == stopped
            assert len(requests) == 2
        finally:
            await second_stream.aclose()
    finally:
        await stream.aclose()


@pytest.mark.asyncio
async def test_call_stop_http_requires_edit_privilege_and_management_scope(runtime, monkeypatch):
    import importlib
    from types import SimpleNamespace
    from unittest.mock import AsyncMock
    from fastapi import Depends, FastAPI, Request
    from core.authorize import GuardProvider, Privileges
    from app.llm import call_router

    _, llm, _, mode = runtime
    mode["gate"] = asyncio.Event()
    key = await start_inference(request_for(llm))
    stream = stream_inference(key)
    first = await anext(stream)
    guards_module = importlib.import_module("core.authorize.guard_provider")
    identity = SimpleNamespace(id=1, is_active=True)

    async def guard(request: Request):
        await guards_module.global_authorization_guard(request, current_user=identity)

    api = FastAPI(dependencies=[Depends(guard)])
    api.include_router(call_router.calls_router)
    guards = GuardProvider()
    guards.scan_app(api)
    monkeypatch.setattr(guards_module, "guard_provider", guards)
    privilege = AsyncMock(return_value=False)
    monkeypatch.setattr(guards_module, "check_privilege", privilege)
    scope = AsyncMock(return_value=SimpleNamespace(agent_ids=frozenset()))
    monkeypatch.setattr(call_router, "current_management_scope", scope)
    try:
        async with AsyncClient(transport=ASGITransport(app=api), base_url="http://test") as client:
            url = f"/llm-calls/{first.call_id}/stop"
            assert (await client.post(url)).status_code == 403
            assert privilege.await_args.args[1] == [Privileges.LLM_CALL_CONTROL]
            privilege.return_value = True
            assert (await client.post(url)).status_code == 404
            assert (await read_inference(key)).status == "running"
            scope.return_value = SimpleNamespace(agent_ids=None)
            trace = (await client.get(f"/llm-calls/{first.call_id}")).json()
            assert trace["inference_attempt_id"] == str(first.attempt_id)
            assert (await client.post(url)).status_code == 202
            await state(key, "stopped")
            assert (await client.post(url)).status_code == 202
            assert (await client.delete(f"/llm-calls/{first.call_id}")).status_code == 204
            assert (await client.get(f"/llm-calls/{first.call_id}")).status_code == 404
            attempt = (await read_inference(key)).attempts[0]
            assert first.call_id in attempt.call_ids and attempt.result is not None
    finally:
        await stream.aclose()


@pytest.mark.asyncio
async def test_stream_catches_up_after_a_missed_notification(runtime, monkeypatch):
    _, llm, requests, mode = runtime
    mode["gate"] = asyncio.Event()
    monkeypatch.setattr(notifications, "RECONCILE_SECONDS", 0.2)
    key = await start_inference(request_for(llm))
    stream = stream_inference(key)
    first = await anext(stream)
    async with get_db_session() as db:
        attempt = await db.get(LLMInferenceAttempt, first.attempt_id)
        owner = InferenceOwner(key, attempt.id, attempt.lease_token)
    token = inference_owner.set(owner)
    consumer = asyncio.create_task(anext(stream))
    try:
        # Lose every subsequent advisory signal: the durable cursor must still
        # catch up, without admitting another generation or duplicating a message.
        monkeypatch.setattr(notifications, "notify", lambda *_args: None)
        await asyncio.sleep(0.1)
        async with get_db_session():
            await append_events(first.call_id, [{"kind": "message", "message":
                first.message.model_copy(update={"content": "Recovered from journal"}).model_dump(mode="json"),
            }])
        recovered = await asyncio.wait_for(consumer, 5)
        assert recovered.message.content == "Recovered from journal"
        assert recovered.sequence > first.sequence
        assert len(requests) == 1
    finally:
        inference_owner.reset(token)
        consumer.cancel()
        await asyncio.gather(consumer, return_exceptions=True)
        await stream.aclose()


@pytest.mark.asyncio
async def test_worker_drains_more_than_one_admission_page_without_polling(runtime):
    from app.llm import llm_provider_service
    from app.llm.provider_schemas import LLMProviderUpdate

    _, llm, requests, mode = runtime
    mode["concurrent"] = True
    # This scenario protects pagination wakeups; provider capacity is exercised
    # separately with slow calls and a finite limit.
    await llm_provider_service.update_provider(llm.llm_provider_id, LLMProviderUpdate(max_concurrent_calls=0))
    # Existing committed work must be found at startup, even if its notifications
    # were emitted before any worker subscribed.
    keys = []
    async with get_db_session():
        for _ in range(store.PENDING_BATCH_SIZE + 1):
            keys.append(await store.create(request_for(llm)))
    await execution.start()
    async with asyncio.timeout(15):
        await asyncio.gather(*(state(key, "completed") for key in keys))
    assert len(requests) == len(keys)


@pytest.mark.asyncio
async def test_restart_recovers_all_expired_pages_without_reexecuting(runtime):
    from sqlalchemy import func

    _, llm, requests, _ = runtime
    keys = []
    async with get_db_session() as db:
        for _ in range(store.RECOVERY_BATCH_SIZE + 1):
            keys.append(await store.create(request_for(llm)))
        await db.execute(update(LLMInference).where(LLMInference.id.in_(keys)).values(status="running"))
        await db.execute(update(LLMInferenceAttempt).where(LLMInferenceAttempt.inference_id.in_(keys)).values(
            status="running", lease_token=uuid4(),
            lease_expires_at=datetime.now(timezone.utc) - timedelta(seconds=1),
        ))
    await execution.start()
    async with asyncio.timeout(10):
        while True:
            async with get_db_session() as db:
                interrupted = await db.scalar(select(func.count()).select_from(LLMInference).where(
                    LLMInference.id.in_(keys), LLMInference.status == "interrupted",
                ))
            if interrupted == len(keys):
                break
            await asyncio.sleep(0.02)
    assert requests == []


@pytest.mark.asyncio
async def test_queued_stop_and_duplicate_admission_never_contact_provider(runtime):
    _, llm, requests, _ = runtime
    request = request_for(llm)
    key = uuid4()
    # Freeze the public request (including model/fallback resolution) before
    # putting it in the queue without starting the worker.
    await prepare_inference(request, inference_id=key)
    await execution.transaction(lambda: store.command(key, "start", uuid4()))
    await control_inference(key, "stop")
    await start_inference(request, inference_id=key)
    snapshot = await state(key, "stopped")
    assert len(snapshot.attempts) == 1
    assert [event.kind async for event in stream_inference(key)] == ["result"]
    assert requests == []
    with pytest.raises(ValueError):
        await start_inference(
            request.model_copy(update={"prompt": "Another request"}), inference_id=key
        )
    with pytest.raises(ValueError):
        await control_inference(key, "resume")


@pytest.mark.asyncio
async def test_concurrent_executors_claim_only_one_provider_request(runtime):
    _, llm, requests, _ = runtime
    key = await execution.transaction(lambda: store.create(request_for(llm)))
    admitted = await read_inference(key)
    assert not admitted.request.rust_text_wire
    await asyncio.gather(execution.execute(key), execution.execute(key))
    result = await read_inference(key)
    assert result.status == "completed"
    assert result.request == admitted.request
    assert result.attempts[0].id == admitted.attempts[0].id
    if runtime_binary(RuntimeFeature.TEXT_WIRE) is not None:
        assert result.attempts[0].result.metadata["inference_backend"] == "rust_text"
    assert len(requests) == 1
    assert len(result.attempts[0].call_ids) == 1


@pytest.mark.asyncio
async def test_silent_stream_does_no_sql_then_wakes_without_transferring_histories(runtime, monkeypatch):
    db, llm, _, mode = runtime
    mode["gate"] = asyncio.Event()
    request = request_for(llm).model_copy(update={"prompt": "Synthetic context. " * 10_000})
    key = await start_inference(request)
    stream = stream_inference(key)
    first = await asyncio.wait_for(anext(stream), 10)
    async with get_db_session() as session:
        attempt = await session.get(LLMInferenceAttempt, first.attempt_id)
        owner = InferenceOwner(key, attempt.id, attempt.lease_token)
    transferred_histories = []
    idle_queries = []
    reads = 0
    read_messages = reader.messages

    async def count_read(*args):
        nonlocal reads
        reads += 1
        return await read_messages(*args)

    monkeypatch.setattr(reader, "messages", count_read)

    def observe_columns(_connection, cursor, _statement, _parameters, _context, _many):
        if "llm_inference" in _statement.lower() or "llm_call_event" in _statement.lower():
            idle_queries.append(_statement)
        columns = {column[0] for column in (cursor.description or [])}
        if columns & {"request", "request_messages", "prompt", "system_prompt"}:
            transferred_histories.append(columns)

    engine = db.bind.sync_engine
    event.listen(engine, "after_cursor_execute", observe_columns)
    token = inference_owner.set(owner)
    next_event = asyncio.create_task(anext(stream))
    try:
        # Let the initial read catch up, then measure the same silent interval
        # before/after the change. An idle subscriber must not scan PostgreSQL.
        await asyncio.sleep(0.1)
        settled_reads = reads
        assert settled_reads >= 1
        idle_queries.clear()
        await asyncio.sleep(0.7)
        assert reads == settled_reads
        assert idle_queries == [], f"{len(idle_queries)} SQL statements while the provider was silent"
        assert await execution.transaction(lambda: store.heartbeat(owner)) == "running"
        async with get_db_session():
            await append_events(first.call_id, [{"kind": "message", "message":
                first.message.model_copy(update={"content": "Still progressing"}).model_dump(mode="json"),
            }])
        received = await asyncio.wait_for(next_event, 10)
        assert received.message.content == "Still progressing"
        assert transferred_histories == []
    finally:
        if not next_event.done():
            next_event.cancel()
        await asyncio.gather(next_event, return_exceptions=True)
        inference_owner.reset(token)
        event.remove(engine, "after_cursor_execute", observe_columns)
        mode["gate"].set()
        await state(key, "completed")
        await stream.aclose()


@pytest.mark.asyncio
async def test_trace_preparation_does_not_block_inference_journal(runtime, monkeypatch):
    _, llm, _, mode = runtime
    mode["gate"] = asyncio.Event()
    key = await start_inference(request_for(llm))
    stream = stream_inference(key)
    first = await asyncio.wait_for(anext(stream), 10)
    async with get_db_session() as db:
        attempt = await db.get(LLMInferenceAttempt, first.attempt_id)
        owner = InferenceOwner(key, attempt.id, attempt.lease_token)

    preparing = asyncio.Event()
    release = threading.Event()
    loop = asyncio.get_running_loop()
    original = llm_call_service._compact_trace_output

    def prepare(trace):
        loop.call_soon_threadsafe(preparing.set)
        if not release.wait(10):
            raise TimeoutError("Test did not release trace preparation")
        return original(trace)

    monkeypatch.setattr(llm_call_service, "_compact_trace_output", prepare)
    finalizer = asyncio.create_task(
        llm_call_service.finalize_call(first.call_id, trace={})
    )
    try:
        await asyncio.wait_for(preparing.wait(), 10)
        token = inference_owner.set(owner)
        try:
            async with get_db_session() as db:
                await db.execute(text("SET LOCAL lock_timeout = '200ms'"))
                written = await append_events(first.call_id, [{
                    "kind": "message",
                    "message": first.message.model_copy(
                        update={"content": "Additional progress"}
                    ).model_dump(mode="json"),
                }])
            assert len(written) == 1
            assert await execution.transaction(lambda: store.heartbeat(owner)) == "running"
        finally:
            inference_owner.reset(token)
    finally:
        release.set()
        await asyncio.wait_for(finalizer, 10)
        await stream.aclose()
        await control_inference(key, "stop")
        await state(key, "stopped")


@pytest.mark.asyncio
async def test_stop_between_call_admission_and_provider_send_closes_physical_trace(
    runtime, monkeypatch
):
    _, llm, requests, _ = runtime
    admitted = asyncio.Event()

    async def publish(channel, event, *_args):
        if channel == "llm_call" and event == "create":
            admitted.set()
            await asyncio.Event().wait()

    monkeypatch.setattr(llm_call_service.websocket, "emit", publish)
    key = await start_inference(request_for(llm))
    await asyncio.wait_for(admitted.wait(), 10)
    await control_inference(key, "stop")
    stopped = await state(key, "stopped")
    call_id = stopped.attempts[0].call_ids[0]
    async with get_db_session():
        call = await llm_call_service.get_call(call_id)
        assert call.status == "cancelled"
        assert (await read_inference_result(call_id)).success is False
    assert not requests


@pytest.mark.asyncio
async def test_waiting_consumer_survives_pause_and_disconnect_does_not_cancel_work(
    runtime, monkeypatch
):
    from app.llm.retention import prune_traces
    from core.params import runtime_settings

    db, llm, requests, mode = runtime
    mode["gate"] = asyncio.Event()
    consumer = asyncio.create_task(execution.run_text(request_for(llm)))
    async with asyncio.timeout(10):
        key = None
        while key is None:
            key = await db.scalar(select(LLMInference.id))
            await asyncio.sleep(0.02)
    stream = stream_inference(key)
    first = await anext(stream)
    await stream.aclose()
    call = await db.get(LLMCall, first.call_id)
    call.updated_at = datetime.now(timezone.utc) - timedelta(days=1)
    await db.commit()
    assert await llm_call_service.reconcile_stale_running_calls() == 0
    assert (await read_inference(key)).status == "running"
    await control_inference(key, "pause")
    await state(key, "paused")
    assert not consumer.done()
    # Backdating a call alone does not expire a recently paused attempt.
    call = await db.get(LLMCall, first.call_id)
    call.completed_at = call.updated_at = datetime.now(timezone.utc) - timedelta(days=40)
    await db.commit()
    monkeypatch.setattr(runtime_settings, "LLM_TRACE_RETENTION_DAYS", 30)
    assert await prune_traces() == 0
    await llm_call_service.cleanup_all()
    with pytest.raises(llm_call_service.InferenceCallDeletionError):
        await llm_call_service.delete_call(first.call_id)
    assert (await read_inference_result(first.call_id)).messages[0].content == "Je réfléchis."
    await control_inference(key, "resume")
    mode["gate"].set()
    result = await asyncio.wait_for(consumer, 10)
    assert result.output == "Bonjour !" and len(result.messages) == 2
    assert len(requests) == 2


@pytest.mark.asyncio
async def test_cancelling_waiting_consumer_acknowledges_stop_and_keeps_partial(runtime):
    db, llm, _, mode = runtime
    mode["gate"] = asyncio.Event()
    consumer = asyncio.create_task(execution.run_text(request_for(llm)))
    async with asyncio.timeout(10):
        key = None
        while key is None:
            key = await db.scalar(select(LLMInference.id))
            await asyncio.sleep(0.02)
    stream = stream_inference(key)
    await anext(stream)
    consumer.cancel()
    with pytest.raises(asyncio.CancelledError):
        await asyncio.wait_for(consumer, 10)
    stopped = await read_inference(key)
    assert stopped.status == "stopped"
    assert stopped.attempts[0].result.messages[0].content == "Je réfléchis."
    assert stopped.attempts[0].result.usage.requests == 1
    await stream.aclose()


@pytest.mark.asyncio
async def test_worker_shutdown_records_interruption_without_automatic_reexecution(runtime):
    _, llm, requests, mode = runtime
    mode["gate"] = asyncio.Event()
    key = await start_inference(request_for(llm))
    stream = stream_inference(key)
    await anext(stream)
    await asyncio.wait_for(execution.stop(), 10)
    snapshot = await read_inference(key)
    assert snapshot.status == "interrupted"
    assert snapshot.attempts[0].result.messages[0].content == "Je réfléchis."
    await execution.start()
    assert await execution.transaction(store.pending) == []
    assert len(requests) == 1
    mode["gate"].set()
    await control_inference(key, "resume")
    completed = await state(key, "completed")
    assert completed.attempts[0] == snapshot.attempts[0]
    assert len(requests) == 2
    await stream.aclose()


@pytest.mark.asyncio
async def test_execution_restores_saved_authority_instead_of_first_caller_context(runtime):
    from app.llm.subscription_policy import llm_execution_scope, SubscriptionAccessError
    from app.llm.tests.test_subscription_policy import _user

    db, llm, requests, _ = runtime
    owner = await _user(db, "durable-owner")
    other = await _user(db, "durable-other")
    llm.provider.catalog_code = "openai-codex"
    llm.provider.provider_type = "openai_codex"
    llm.provider.oauth_credentials = '{"access_token":"test-only-token"}'
    llm.provider.user_id = owner.id
    llm.provider.subscription_acknowledged = True
    await db.commit()
    # Start the shared worker from an unrelated authority. It must inherit none.
    with llm_execution_scope(requester_user_id=other.id, api_token_label="Unrelated client"):
        await execution.start()
        with pytest.raises(SubscriptionAccessError):
            await start_inference(request_for(llm))
    assert not requests
    with llm_execution_scope(requester_user_id=owner.id, api_token_label="Original client"):
        key = await start_inference(request_for(llm))
    completed = await state(key, "completed")
    call = await db.get(LLMCall, completed.attempts[0].call_ids[0])
    assert call.requester_user_id == owner.id
    assert call.api_token_label == "Original client"
    assert len(requests) == 1


@pytest.mark.asyncio
async def test_expired_lease_preserves_partial_rejects_late_writer_and_requires_resume(runtime, monkeypatch):
    assert runtime_binary(RuntimeFeature.INFERENCE_LIFECYCLE) is not None

    async def reject_python_recovery():
        pytest.fail("Recovery fell back to the legacy transaction.")

    monkeypatch.setattr(store, "recover_expired", reject_python_recovery)
    db, llm, requests, mode = runtime
    mode["gate"] = asyncio.Event()
    key = await start_inference(request_for(llm))
    stream = stream_inference(key)
    first = await asyncio.wait_for(anext(stream), 10)
    attempt = await db.get(LLMInferenceAttempt, first.attempt_id)
    old_owner = InferenceOwner(key, attempt.id, attempt.lease_token)
    await db.execute(
        update(LLMInferenceAttempt)
        .where(LLMInferenceAttempt.id == attempt.id)
        .values(
            lease_expires_at=datetime.now(timezone.utc) - timedelta(seconds=1),
        )
    )
    await db.commit()
    assert await lifecycle.recover_expired() == 1
    interrupted = await state(key, "interrupted")
    assert interrupted.attempts[0].result.messages[0].content == "Je réfléchis."
    assert (await read_inference_result(first.call_id)).success is False
    assert len(requests) == 1
    token = inference_owner.set(old_owner)
    try:
        with pytest.raises(store.LostInferenceLease):
            await execution.transaction(
                lambda: append_events(
                    first.call_id,
                    [
                        {
                            "kind": "message",
                            "message": first.message.model_copy(
                                update={"content": "late"}
                            ).model_dump(mode="json"),
                        }
                    ],
                )
            )
    finally:
        inference_owner.reset(token)
    assert await read_inference(key) == interrupted
    assert (await anext(stream)).kind == "result"
    await stream.aclose()
    mode["gate"].set()
    await control_inference(key, "resume")
    completed = await state(key, "completed")
    assert len(completed.attempts) == 2
    assert len(requests) == 2
    with pytest.raises(store.LostInferenceLease):
        await lifecycle.heartbeat(old_owner)
    with pytest.raises(store.LostInferenceLease):
        await lifecycle.finish(old_owner, AIResult(prompt="Late result"), interrupted=False)
    model_id = llm.id
    token = inference_owner.set(old_owner)
    try:
        with pytest.raises(store.LostInferenceLease):
            await llm_call_service.create_running_call(
                purpose=None, task_id=None, agent_run_id=None, agent_id=None, llm_id=model_id,
                provider_name="synthetic", provider_code=None, requested_model="synthetic",
                effective_model="synthetic", stream=False, request_body={},
            )
    finally:
        inference_owner.reset(token)
    assert len((await db.scalars(select(LLMCall.id).where(LLMCall.llm_id == model_id))).all()) == 2
    assert await read_inference(key) == completed


@pytest.mark.asyncio
async def test_native_terminal_keeps_the_full_structured_payload(runtime):
    _, llm, requests, _ = runtime
    key = await execution.transaction(lambda: store.create(request_for(llm)))
    claimed = await lifecycle.claim(key)
    assert claimed is not None
    owner, _ = claimed
    payload = {"number": 2**100, "data": "é" * (8 * 1024 * 1024 + 128)}
    await lifecycle.finish(owner, AIResult(prompt="Synthetic result", structured_output=payload), interrupted=False)
    [done] = [event async for event in stream_inference(key)]
    assert done.kind == "result" and done.result.structured_output == payload
    assert (await read_inference(key)).attempts[0].result.structured_output == payload
    assert requests == []


@pytest.mark.asyncio
async def test_attempt_journal_commits_atomic_ordered_batches_without_the_orm_writer(runtime, monkeypatch):
    assert runtime_binary(RuntimeFeature.INFERENCE_JOURNAL) is not None

    async def reject_python_writer(*_args):
        pytest.fail("The autonomous worker used the legacy journal writer.")

    monkeypatch.setattr(journal, "append_events", reject_python_writer)
    db, llm, _, mode = runtime
    gate = mode["gate"] = asyncio.Event()
    key = await start_inference(request_for(llm))
    stream = stream_inference(key)
    try:
        first = await asyncio.wait_for(anext(stream), 10)
        attempt = await db.get(LLMInferenceAttempt, first.attempt_id)
        assert attempt is not None and attempt.lease_token is not None
        owner = InferenceOwner(key, attempt.id, attempt.lease_token)
        stale = InferenceOwner(key, attempt.id, uuid4())

        # A second physical call under the active attempt lets us drive
        # concurrent batches without relying on the provider's chunk timing.
        call = LLMCall(inference_attempt_id=attempt.id, cost=0.25, cost_estimated=False,
                       input_tokens=7, usage={"input_tokens": 7})
        db.add(call)
        await db.flush()
        db.add(LLMCallEvent(call_id=call.id, sequence=0, payload={"kind": "request"}))
        await db.commit()
        baseline = await db.scalar(select(LLMInference.event_sequence).where(LLMInference.id == key))
        message = {"kind": "message", "message": first.message.model_dump(mode="json")}
        wire = {"kind": "wire", "wire": {"synthetic": True}}

        async def write(writer, *events):
            async with journal.attempt_journal(writer):
                return await journal.persist_events(call.id, list(events))

        with notifications.subscribe("messages", key) as messages, notifications.subscribe("wire", key) as wires:
            with pytest.raises(store.LostInferenceLease):
                await write(stale, message)
            with pytest.raises(ValueError, match="terminal result must be the last"):
                await write(owner, {"kind": "result", "result": {}}, wire)
            assert not messages.is_set() and not wires.is_set()

            first_batch, second_batch = await asyncio.gather(write(owner, message, wire), write(owner, message))
            seen = sorted((event for batch in (first_batch, second_batch) for event in batch),
                          key=lambda event: event["sequence"])
            assert [event["sequence"] for event in seen] == [1, 2, 3]
            assert messages.is_set() and wires.is_set()
            last, = await write(owner, {"kind": "result", "result": {"cost": 100}})
            assert last["sequence"] == 4 and last["result"]["cost"] == 0.25
            assert last["result"]["usage"]["input_tokens"] == 7
            assert last["result"]["usage"]["token_quality"] == "exact"
            assert last["result"]["usage"]["cost_quality"] == "exact"
            with pytest.raises(ValueError, match="already terminal"):
                await write(owner, message)

        async with get_db_session() as reader:
            rows = list(await reader.scalars(select(LLMCallEvent)
                        .where(LLMCallEvent.call_id == call.id, LLMCallEvent.sequence > 0)
                        .order_by(LLMCallEvent.sequence)))
            assert [row.payload for row in rows] == [*seen, last]
            assert [row.inference_sequence for row in rows] == list(range(baseline + 1, baseline + 5))
            assert all(row.inference_id == key for row in rows)
    finally:
        gate.set()
        await stream.aclose()
    await state(key, "completed")


@pytest.mark.asyncio
async def test_native_cursor_reconnects_across_pages_and_keeps_each_attempt_separate(runtime, monkeypatch):
    assert runtime_binary(RuntimeFeature.INFERENCE_CURSOR) is not None

    async def reject_python_reader(*_args):
        pytest.fail("The committed stream used the legacy journal reader.")

    monkeypatch.setattr(store, "read_event_batch", reject_python_reader)
    fixture_db, llm, _, mode = runtime
    mode["gate"] = asyncio.Event()
    key = await start_inference(request_for(llm))
    stream = stream_inference(key)
    try:
        first = await asyncio.wait_for(anext(stream), 10)
        await control_inference(key, "pause")
        paused = await state(key, "paused")
        expected = [first, await asyncio.wait_for(anext(stream), 10)]
        assert expected[-1].kind == "result"
        with pytest.raises(StopAsyncIteration):
            await anext(stream)
        mode["gate"].set()
        await control_inference(key, "resume")
        completed = await state(key, "completed")
        assert paused.attempts[0].id != completed.attempts[-1].id
    finally:
        await stream.aclose()

    attempt_id, status, first_page = await reader.messages(key, first.attempt_id, 0, 1)
    assert attempt_id == first.attempt_id and status == "paused"
    assert first_page == expected[:1]
    attempt_id, status, final_page = await reader.messages(key, attempt_id, first.sequence, 1)
    assert status == "paused" and final_page == expected[1:]
    assert (await reader.messages(key, attempt_id, final_page[0].sequence, 1))[2] == []
    latest, status, _ = await reader.messages(key, None, 10**40, 1)
    assert latest == completed.attempts[-1].id and status == "completed"
    with pytest.raises(LookupError):
        await reader.messages(uuid4(), attempt_id, 0)

    # Cancel an actual PostgreSQL read in flight, then reuse the pool. A late
    # reply from the cancelled conversation must not become the next page.
    await fixture_db.commit()
    async with get_db_session() as blocker:
        await blocker.execute(text("SET LOCAL lock_timeout = '2s'"))
        await blocker.execute(text("LOCK TABLE llm_call_events IN ACCESS EXCLUSIVE MODE"))
        cancelled = asyncio.create_task(reader.messages(key, attempt_id, 0))
        try:
            async with get_db_session() as observer:
                async with asyncio.timeout(5):
                    while not await observer.scalar(text("""
                        SELECT EXISTS (
                            SELECT 1 FROM pg_stat_activity
                            WHERE datname = current_database()
                            AND application_name = 'galaris-inference-cursor'
                            AND wait_event_type = 'Lock'
                        )
                    """)):
                        await observer.rollback()
                        await asyncio.sleep(0.01)
            cancelled.cancel()
            with pytest.raises(asyncio.CancelledError):
                await cancelled
        finally:
            cancelled.cancel()
            await asyncio.gather(cancelled, return_exceptions=True)
            await blocker.rollback()
    _, reopened_status, reopened = await reader.messages(key, latest, 0)
    assert reopened_status == "completed"
    assert reopened and all(event.attempt_id == latest for event in reopened)

    # Historical recovery can have committed a terminal JSONB value larger
    # than a native control frame. Reopening must preserve it in full.
    historical = await execution.transaction(lambda: store.create(request_for(llm), prepared=True))
    historical_payload = {**reopened[-1].result.model_dump(mode="json"),
        "metadata": {"content": "é" * (8 * 1024 * 1024 + 128), "number": 2**100}}
    async with get_db_session() as writer:
        await writer.execute(update(LLMInferenceAttempt)
            .where(LLMInferenceAttempt.inference_id == historical)
            .values(status="completed", final_sequence=1, result=historical_payload))
    _, historical_status, [terminal] = await reader.messages(historical, None, 0)
    assert historical_status == "completed"
    assert terminal.result.metadata == historical_payload["metadata"]


@pytest.mark.asyncio
@pytest.mark.parametrize("through_lab", [False, True])
async def test_real_lab_memory_extraction_keeps_validation_retries_and_cost(runtime, through_lab):
    # This guarantee moved from the text pilot suite: detached admission requires
    # independent committed connections rather than the rollback fixture.
    from app.lab.mechanism_registry import evaluate_mechanism, get_mechanism
    from app.dream.evaluation import evaluate_memory_extraction
    from app.llm.accounting_scope import llm_call_accounting
    from app.llm import llm_correlation_scope

    db, llm, requests, mode = runtime
    mode.update(outputs=["invalid JSON", '{"operations":[]}'])
    definition = get_mechanism("memory_extraction")
    input_data = {**definition.default_input, "current": [{"role": "human", "text": "Bonjour."}]}
    with llm_call_accounting() as accounting, llm_correlation_scope("lab-pilot"):
        if through_lab:
            output, cost = await evaluate_mechanism(definition, input_data=input_data, llm=llm)
        else:
            output, cost = await evaluate_memory_extraction(input_data=input_data, llm=llm)
    assert output == {"operations": [], "relevant_memory_ids": [], "ranked_memory_ids": []}
    assert len(requests) == 2
    assert "previous response was rejected" in requests[1]["messages"][0]["content"]
    calls = list(await db.scalars(select(LLMCall).order_by(LLMCall.started_at)))
    assert len(calls) == 2
    assert accounting.cost == cost == pytest.approx(sum(call.cost for call in calls))
    assert {call.correlation_ref for call in calls} == {"lab-pilot"}
    for call in calls:
        result = await read_inference_result(call.id)
        assert result is not None
        assert result.cost == call.cost
        assert result.metadata["llm_call_id"] == str(call.id)
        assert call.inference_attempt_id is not None
