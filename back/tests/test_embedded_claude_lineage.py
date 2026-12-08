"""Exercise the bundled Claude CLI, real gateway and durable inference journal."""

import asyncio
import json
from contextlib import aclosing
from dataclasses import replace
from datetime import datetime, timedelta, timezone
from types import SimpleNamespace
from uuid import UUID, uuid4

import pytest
from httpx import AsyncClient
from sqlalchemy import select

from app.agent import Agent, Title
from app.agent.facade import build_run_request, stream
from app.connection import Connection
from app.connection.models import ConnectionFunctionState
from app.document.data.models import Dataset
from app.harness import claude_driver
from app.harness.tests.test_ssh_checkpoint_recovery import ssh_with_lost_acknowledgement  # noqa: F401 - shared SSH fixture
from app.llm.embedded_runtime import EmbeddedWorkInference
from app.llm.models import LLMCall, LLMCallEvent
from app.llm.profile_models import LlmProfile
from app.messenger import MessengerUser
from app.services import ServiceModel
from app.services.authorization_models import ActionAuthorization
from app.services.facade import answer_action, wake_authorization_context
from app.work import Work, WorkStatus
from app.work import runner, scheduler, work_service
from app.work.models import WorkAttempt
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session, middleware
from core.params import runtime_settings
from core.user.auth_service import create_access_token_for_user
from core.user.models import User
from main import app
from tests.test_embedded_claude_chat_effects import _gateway, _http_server
from tests.test_inference_lifecycle import runtime  # noqa: F401 - shared provider fixture


@pytest.mark.asyncio
@pytest.mark.parametrize("driver", ["internal", "claude_embedded"])
@pytest.mark.parametrize("streaming", [False, True], ids=["json", "sse"])
async def test_agent_openai_completion_keeps_the_selected_harness_and_exact_lineage(
    runtime, committed_database, monkeypatch, tmp_path, driver, streaming,
):
    from app.llm import profile_service

    db, model, requests, mode = runtime
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", tmp_path)
    receipts = []
    answer = "Synthetic completion confirmed."
    decision = json.dumps({"route": "EXEC", "effort": "standard", "language": "en", "organization": "direct"})
    mode.update(concurrent=True, structured=lambda _body: len(requests) == 1, outputs=[decision, answer],
                chat_response_ids=receipts)

    user = User(email=f"agent-api-{uuid4().hex}@example.test", hashed_password="unused")
    profile = LlmProfile(label="Synthetic API profile", text_low_llm_id=model.id, text_standard_llm_id=model.id)
    db.add_all([user, profile])
    await db.flush()
    role = await db.scalar(select(Role).where(Role.code == "admin"))
    title = await db.scalar(select(Title.id).limit(1))
    assert role is not None and title is not None
    agent = Agent(code=f"agent-api-{uuid4().hex}", first_name="Synthetic", last_name="API",
                  user_id=user.id, title_id=title, profile_id=profile.id, agent_driver=driver)
    db.add_all([agent, Assignment(user_id=user.id, role_id=role.id, is_default=True)])
    await db.commit()
    assert await profile_service.set_current_profile_id(profile.id)
    access_token = await create_access_token_for_user(user, db, role_id=role.id)
    await db.commit()
    conversation_id = f"synthetic-api-{uuid4().hex}"
    question = "Repeat the synthetic reference FERN-204."

    scheduler.start()
    try:
        async with _http_server(app) as origin, AsyncClient(base_url=origin, timeout=30, trust_env=False) as client:
            monkeypatch.setattr(claude_driver, "CLAUDE_GATEWAY", f"{origin}/api/llm/anthropic")
            response = await client.post(
                "/api/agent/openai/chat/completions",
                headers={"Authorization": f"Bearer {access_token}"},
                json={"model": agent.code, "conversation_id": conversation_id, "stream": streaming,
                      "messages": [{"role": "user", "content": question}]},
            )
    finally:
        await scheduler.stop()

    assert response.status_code == 200
    if streaming:
        assert response.headers["content-type"].startswith("text/event-stream")
        frames = [line.removeprefix("data: ") for line in response.text.splitlines() if line.startswith("data: ")]
        assert frames[-1] == "[DONE]" and frames.count("[DONE]") == 1
        chunks = [json.loads(frame) for frame in frames[:-1]]
        assert len({chunk["id"] for chunk in chunks}) == 1
        assert all(chunk["model"] == agent.code for chunk in chunks)
        assert chunks[0]["conversation_id"] == conversation_id
        choices = [chunk["choices"][0] for chunk in chunks]
        assert choices[0]["delta"]["role"] == "assistant"
        assert "".join(choice["delta"].get("content", "") for choice in choices) == answer
        assert [choice["finish_reason"] for choice in choices if choice["finish_reason"] is not None] == ["stop"]
        assert choices[-1]["finish_reason"] == "stop"
    else:
        payload = response.json()
        assert payload["model"] == agent.code and payload["conversation_id"] == conversation_id
        [choice] = payload["choices"]
        assert choice["message"]["role"] == "assistant" and choice["message"]["content"] == answer
        assert choice["finish_reason"] == "stop"

    [work] = (await db.scalars(select(Work).where(Work.agent_id == agent.id))).all()
    assert work.status == WorkStatus.SUCCESS and work.requester_user_id == user.id
    assert work.data["conversation_id"] == f"human:{user.id}:{conversation_id}"
    result = work.get_execution_result()
    assert result is not None and result.success and result.result == answer
    assert result.metadata["driver_code"] == driver
    calls = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == model.id).order_by(LLMCall.started_at))).all()
    assert len(requests) == len(receipts) == len(calls) == 2
    assert [call.upstream_request_id for call in calls] == receipts
    assert [call.purpose for call in calls] == ["agent.dispatch", "agent.exec"]
    assert all(call.work_id == work.id and call.agent_id == agent.id and call.status == "completed" for call in calls)
    assert all(question in json.dumps(request["messages"]) for request in requests)
    attempts = (await db.scalars(select(WorkAttempt).where(WorkAttempt.work_id == work.id)
                                  .order_by(WorkAttempt.attempt_number))).all()
    # The audit stores the state at claim, before dispatch or execution advances it.
    assert [attempt.phase for attempt in attempts] == [WorkStatus.CREATE.value, WorkStatus.DISPATCH.value]
    assert [call.work_attempt_id for call in calls] == [attempt.id for attempt in attempts]
    assert str(calls[1].agent_run_id) == result.metadata["run_id"]
    if driver == "claude_embedded":
        assert calls[1].correlation_ref == f"work:{work.id}:attempt:{calls[1].work_attempt_id}"
    assert list(tmp_path.iterdir()) == []


@pytest.mark.asyncio
@pytest.mark.parametrize(("content", "finish_reason"), [
    pytest.param("Synthetic truncated answer", "length", id="truncated"),
    pytest.param("", "stop", id="empty"),
])
async def test_claude_does_not_report_an_unusable_provider_answer_as_success(tmp_path, content, finish_reason):
    from fastapi import FastAPI
    from fastapi.responses import Response
    from unittest.mock import AsyncMock

    from app.harness.claude_runtime import stream_turn
    from app.llm.anthropic_service import AnthropicStreamTranslator

    provider = FastAPI()
    model = "claude-sonnet-4-6"
    prepare_media = AsyncMock(return_value=[])
    requests = 0

    @provider.post("/v1/messages")
    async def complete() -> Response:
        nonlocal requests
        requests += 1
        translator = AnthropicStreamTranslator(model, input_tokens=7)
        events = [translator.start()]
        events.extend(translator.feed({"choices": [{"delta": {"content": content}, "finish_reason": finish_reason}],
                                       "usage": {"completion_tokens": 4 if content else 0}}))
        events.extend(translator.finish())
        return Response("".join(events), media_type="text/event-stream")

    async with _http_server(provider) as origin, asyncio.timeout(25):
        events = [event async for event in stream_turn(gateway=origin, credential="synthetic-key", model=model,
                  prompt="Reply with a complete synthetic answer.", system_prompt="You are a test agent.",
                  workspace_root=tmp_path, prepare_media=prepare_media)]
    [result] = [event.result for event in events if event.result is not None]
    assert events[-1].result is result
    assert not result.success and result.failure is not None
    assert requests > 0
    prepare_media.assert_awaited_once()
    assert list(tmp_path.iterdir()) == []


@pytest.mark.asyncio
@pytest.mark.parametrize("limit", [1, 2], ids=["exhausted", "retry-allowed"])
@pytest.mark.parametrize("first_error", [
    pytest.param((503, {"message": "Synthetic transient outage"}), id="sdk-retry"),
    pytest.param((400, {"message": "Synthetic provider rejects stream options",
                        "code": "unsupported_parameter", "param": "stream_options"}), id="gateway-retry"),
    pytest.param((401, {"message": "Synthetic provider token expired"}), id="credential-refresh"),
    pytest.param(None, id="concurrent-admissions"),
])
async def test_claude_retry_cannot_exceed_the_physical_request_budget(
    runtime, committed_database, monkeypatch, tmp_path, limit, first_error,
):
    db, model, requests, mode = runtime
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "WORK_AGENT_MAX_REQUESTS", limit)
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", tmp_path)
    mode.update(concurrent=True, first_error=first_error)
    refreshes = []
    if first_error is not None and first_error[0] == 401:
        from app.llm import proxy_service

        async def prepare_request(provider_id, connection, body, *, force_stream, force_refresh=False):
            refreshes.append(force_refresh)
            return SimpleNamespace(endpoint="https://provider.test/v1/chat/completions", body=body,
                                   headers={"Authorization": "Bearer synthetic"})

        transport = SimpleNamespace(stream_only=False, prepare_request=prepare_request,
                                    create_stream_adapter=lambda model: None)
        monkeypatch.setattr(proxy_service, "chat_transport_for", lambda connection: transport)
    user = User(email=f"claude-budget-{uuid4()}@example.test", hashed_password="unused")
    profile = LlmProfile(label="Synthetic request budget", text_standard_llm_id=model.id)
    db.add_all([user, profile])
    await db.flush()
    agent = Agent(code=f"claude-budget-{uuid4().hex}", user_id=user.id, first_name="Claude", last_name="Budget",
                  title_id=await db.scalar(select(Title.id).limit(1)), profile_id=profile.id,
                  agent_driver="claude_embedded")
    db.add(agent)
    await db.flush()
    lease = uuid4()
    work = Work(label="Synthetic request-budget work", objective="Answer one synthetic question without tools.",
                agent=agent, requester_user_id=user.id, status=WorkStatus.EXEC, effort="standard",
                lease_token=lease, lease_owner="claude-budget-test", attempt_count=1,
                lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5))
    db.add(work)
    await db.flush()
    db.add(WorkAttempt(work_id=work.id, attempt_number=1, phase="EXEC", worker_id="claude-budget-test",
                       lease_token=lease))
    await db.commit()
    await db.refresh(agent, attribute_names=["title"])
    request = await build_run_request(work)
    assert request.limits.request_limit == limit
    await db.commit()
    assert request.attempt_id is not None

    if first_error is None:
        origin = EmbeddedWorkInference(
            agent_id=agent.id, work_id=work.id, attempt_id=request.attempt_id, run_id=request.run_id,
            model_id=model.id, model_code=model.code, request_limit=limit,
            executor_profile_effort=request.model.executor_profile_effort,
        )
        body = {"model": model.code, "max_tokens": 16, "stream": True,
                "messages": [{"role": "user", "content": "Synthetic concurrent call"}]}
        async with _gateway(monkeypatch), AsyncClient() as client, asyncio.timeout(25):
            replies = await asyncio.gather(*(client.post(f"{claude_driver.CLAUDE_GATEWAY}/v1/messages",
                headers={"x-api-key": origin.credential()}, json=body) for _ in range(2)))
        assert sorted(reply.status_code for reply in replies) == ([200, 429] if limit == 1 else [200, 200])
        for reply in replies:
            if reply.status_code == 429:
                assert reply.headers["x-should-retry"] == "false"
                assert "model request limit" in reply.json()["error"]["message"]
        expected_statuses = ["completed"] * limit
    else:
        async with _gateway(monkeypatch), asyncio.timeout(25):
            events = [event async for event in stream(request)]
        [result] = [event.result for event in events if event.result is not None]
        assert result.success is (limit == 2)
        if limit == 1:
            assert result.failure is not None and result.failure.code == "quota" and result.failure.retry == "never"
        expected_statuses = ["error", "completed"] if limit == 2 else ["error"]

    calls = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == model.id).order_by(LLMCall.started_at))).all()
    assert len(requests) == len(calls) == limit
    assert all(call.work_id == work.id and call.work_attempt_id == request.attempt_id
               and call.agent_run_id == request.run_id for call in calls)
    assert [call.status for call in calls] == expected_statuses
    if first_error is None:
        assert {reply.headers["x-galaris-llm-call-id"] for reply in replies if reply.status_code == 200} == {
            str(call.id) for call in calls
        }

    if first_error is not None and first_error[0] == 400:
        assert "stream_options" in requests[0]
        if limit == 2:
            assert "stream_options" not in requests[1]
    if first_error is not None and first_error[0] == 401:
        assert refreshes == [False, True]
    if limit == 1 and first_error is not None and first_error[0] == 503:
        from app.agent.facade import _apply_run_result, prepare_run_retry

        monkeypatch.setattr(runtime_settings, "WORK_AGENT_MAX_REQUESTS", 2)
        resumed, resumed_result = request, result
        async with _gateway(monkeypatch), asyncio.timeout(25):
            for number in (2, 3):
                await db.refresh(work)
                if number == 3:
                    _apply_run_result(work, resumed_result, resumed)
                    assert "_agent_run_identity" not in work.data
                    work.data = prepare_run_retry(work.data)
                work.lease_token = uuid4()
                work.lease_owner = "replacement-worker"
                work.attempt_count = number
                db.add(WorkAttempt(work_id=work.id, attempt_number=number, phase="EXEC", worker_id=work.lease_owner,
                                   lease_token=work.lease_token))
                await db.commit()
                previous_attempt = resumed.attempt_id
                resumed = await build_run_request(work)
                await db.commit()
                assert resumed.attempt_id != previous_attempt and resumed.run_id == request.run_id
                resumed_events = [event async for event in stream(resumed)]
                [resumed_result] = [event.result for event in resumed_events if event.result is not None]
                assert len(requests) == 1
                assert resumed_result.failure is not None and resumed_result.failure.code == "quota"
                assert resumed.limits.request_limit == 1
        assert (await db.scalars(select(LLMCall.id).where(LLMCall.llm_id == model.id))).all() == [calls[0].id]


@pytest.mark.asyncio
@pytest.mark.parametrize("driver", ["internal", "claude_embedded"], ids=["pydantic", "claude"])
@pytest.mark.parametrize("recovery", [
    "receipt", "reported-receipt", "reported-batch", "quiet-recovery", "running-start", "running-exec", "missing",
    "wrong-operation", "changed-console", "revoked-tool", "revoked-during-lookup",
])
async def test_embedded_reconciles_a_lost_console_receipt_before_another_model_call(
    runtime, committed_database, monkeypatch, tmp_path, recovery, driver, ssh_with_lost_acknowledgement,
):
    from app.agent import HarnessCheckpointError, has_resumable_run_checkpoint
    from app.connection import connection_service
    from app.console import ConsoleResult, SshExecutionTransport

    db, model, requests, mode = runtime
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    workspace = tmp_path / "claude"
    workspace.mkdir()
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", workspace)
    tool_name = "console_start" if recovery == "running-start" else "console_exec"
    reported = recovery in {"reported-receipt", "reported-batch"}
    real_ssh = reported or recovery == "receipt"
    ssh = ssh_with_lost_acknowledgement
    user = User(email=f"console-recovery-{uuid4()}@example.test", hashed_password="unused")
    profile = LlmProfile(label="Synthetic Console recovery", text_standard_llm_id=model.id)
    db.add_all([user, profile])
    await db.flush()
    agent = Agent(code=f"console-recovery-{uuid4().hex}", user_id=user.id, first_name="Synthetic", last_name="Console",
                  title_id=await db.scalar(select(Title.id).limit(1)), profile_id=profile.id, agent_driver=driver)
    db.add(agent)
    await db.flush()
    service = await db.scalar(select(ServiceModel).where(ServiceModel.code == "console"))
    connection = Connection(agent_id=agent.id, service_id=service.id, active=True)
    db.add(connection)
    await db.flush()
    params = {
        "host": "console.example.test", "username": "synthetic",
        "private_key": "synthetic", "known_host_key": "synthetic-pinned-key",
    }
    if real_ssh:
        params = {"host": ssh.config.host, "port": str(ssh.config.port), "username": ssh.config.username,
                  "private_key": ssh.config.private_key.get_secret_value(), "known_host_key": ssh.config.known_host_key}
    await connection_service.set_params_bulk(connection.id, params)
    policy = ConnectionFunctionState(connection_id=connection.id, function_name=tool_name,
                                     state="enabled", enabled=True)
    alternate_tool = "console_exec" if tool_name == "console_start" else "console_start"
    alternate_policy = ConnectionFunctionState(connection_id=connection.id, function_name=alternate_tool,
                                               state="enabled", enabled=True)
    lease = uuid4()
    work = Work(label="Synthetic lost Console receipt", objective="Run the synthetic Console command once.",
                agent=agent, requester_user_id=user.id, status=WorkStatus.EXEC, effort="standard",
                lease_token=lease, lease_owner="initial-console-worker", attempt_count=1,
                lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5))
    db.add_all([policy, alternate_policy, work])
    await db.flush()
    db.add(WorkAttempt(work_id=work.id, attempt_number=1, phase="EXEC",
                       worker_id=work.lease_owner, lease_token=lease))
    await db.commit()
    await db.refresh(agent, attribute_names=["title"])
    request = await build_run_request(work)
    await db.commit()

    command = "printf x >> effect; printf 'Exact synthetic receipt'" if real_ssh else "printf synthetic"
    executions, lookups = [], []
    exec_operation, recover_operation = SshExecutionTransport.exec_operation, SshExecutionTransport.recover_operation
    lost, rechecking, proposed = False, False, False
    acknowledgement = asyncio.Event()

    async def save_if_worker_alive(checkpoint):
        if not lost:
            await request.save_checkpoint(checkpoint)

    async def lose_receipt(self, sent_command, *, operation_id, work_id, **kwargs):
        assert sent_command == command and work_id == work.id
        executions.append(operation_id)
        if real_ssh and not rechecking:
            if reported:
                return await exec_operation(self, sent_command, operation_id=operation_id, work_id=work_id, **kwargs)
            with pytest.raises(RuntimeError, match="no acknowledged operation receipt"):
                await exec_operation(self, sent_command, operation_id=operation_id, work_id=work_id, **kwargs)
        if not rechecking:
            acknowledgement.set()
            await asyncio.Future()
        return ConsoleResult(run_id=operation_id, status="completed", exit_code=0, stdout="Duplicated synthetic operation")

    async def find_receipt(self, operation_id, *, allow_running=False):
        assert allow_running is (tool_name == "console_start") and self.config.host == params["host"]
        lookups.append(operation_id)
        if real_ssh:
            return await recover_operation(self, operation_id, allow_running=allow_running)
        if recovery == "revoked-during-lookup":
            async with get_db_session():
                await connection_service.set_connection_function_state(connection.id, tool_name, "disabled")
            return ConsoleResult(run_id=operation_id, status="completed", exit_code=0, stdout="Revoked synthetic receipt")
        if recovery in {"running-start", "running-exec"}:
            return ConsoleResult(run_id=operation_id, status="running", stdout="Exact synthetic receipt")
        if recovery == "quiet-recovery":
            return ConsoleResult(run_id=operation_id, status="completed", exit_code=0, stdout="Exact synthetic receipt")
        if recovery == "wrong-operation":
            return ConsoleResult(run_id=uuid4(), status="completed", exit_code=0, stdout="Unrelated synthetic receipt")
        return None

    def choose_tools(body):
        nonlocal proposed
        if proposed:
            return []
        proposed = True
        prefix = "mcp__galaris__" if driver == "claude_embedded" else ""
        arguments = {"command": command}
        if real_ssh:
            arguments["cwd"] = str(ssh.work)
        if rechecking:
            if recovery == "quiet-recovery":
                return []
            return [
                ("console-duplicate-exec", f"{prefix}console_exec",
                 {**arguments, "cwd": arguments.get("cwd", "."), "timeout_s": 15}),
                ("console-duplicate-start", f"{prefix}console_start", arguments),
            ]
        calls = [("synthetic-console-command", f"{prefix}{tool_name}", arguments)]
        if recovery == "reported-batch":
            calls.append(("same-batch-console-command", f"{prefix}{alternate_tool}", arguments))
        return calls

    monkeypatch.setattr(SshExecutionTransport, "exec_operation", lose_receipt)
    monkeypatch.setattr(SshExecutionTransport, "recover_operation", find_receipt)
    if real_ssh:
        async def working_helper(transport):
            transport._helper_version = "2"
            return str(ssh.helper)
        monkeypatch.setattr(SshExecutionTransport, "_working_helper", working_helper)
    else:
        monkeypatch.setattr(SshExecutionTransport, "start", lose_receipt)
    receipts = []
    mode.update(concurrent=True, tool_calls_for=choose_tools, chat_response_ids=receipts)
    can_resume = real_ssh or recovery in {"quiet-recovery", "running-start"}
    async with _gateway(monkeypatch), asyncio.timeout(30):
        async def interruptible_run():
            interrupted = replace(request, control=replace(request.control, save_checkpoint=save_if_worker_alive))
            return [event async for event in stream(interrupted)]

        if reported:
            events = await interruptible_run()
            assert len(requests) == 1
            assert not events[-1].result.success
            assert events[-1].result.failure.code == "effect_unknown"
            assert events[-1].result.failure.retry == "reconcile"
        else:
            worker = asyncio.create_task(interruptible_run())
            try:
                await acknowledgement.wait()
            finally:
                lost = True
                worker.cancel()
                with pytest.raises(asyncio.CancelledError):
                    await worker
        [operation_id] = executions
        await db.refresh(work)
        assert has_resumable_run_checkpoint(work)
        checkpoint = work.data["_agent_run_checkpoint"]["data"]["effects"]
        assert checkpoint[0]["operation_id"] == str(operation_id)
        assert checkpoint[0]["status"] == ("outcome_unknown" if reported else "started")

        if real_ssh:
            probe = ssh.transport()
            try:
                async with asyncio.timeout(5):
                    while await recover_operation(probe, operation_id) is None:
                        await asyncio.sleep(0.02)
            finally:
                await probe.close()
        if recovery == "changed-console":
            await connection_service.set_params_bulk(connection.id, {"host": "replacement.example.test"})
        if recovery == "revoked-tool":
            policy.state, policy.enabled = "disabled", False
        work.lease_token = uuid4()
        work.lease_owner = "new-console-worker"
        work.attempt_count = 2
        db.add(WorkAttempt(work_id=work.id, attempt_number=2, phase="EXEC",
                           worker_id=work.lease_owner, lease_token=work.lease_token))
        await db.commit()
        await db.refresh(agent, attribute_names=["title"])
        resumed = await build_run_request(work)
        assert resumed.run_id == request.run_id and resumed.attempt_id != request.attempt_id
        await db.commit()
        previous_calls = len(requests)
        rechecking, proposed = True, False
        if can_resume:
            events = [event async for event in stream(resumed)]
            [result] = [event.result for event in events if event.result is not None]
            assert result.success
        else:
            with pytest.raises(HarnessCheckpointError) as blocked:
                async with aclosing(stream(resumed)) as events:
                    async for _ in events:
                        pytest.fail("An unresolved Console effect emitted an execution event")
            assert blocked.value.failure.code == "effect_unknown" and blocked.value.failure.retry == "never"

    assert executions == [operation_id]
    if real_ssh:
        assert ssh.operations == [operation_id]
        assert (ssh.work / "effect").read_text() == "x"
    assert lookups == ([] if recovery in {"changed-console", "revoked-tool"} else [operation_id])
    if can_resume:
        assert "Exact synthetic receipt" in json.dumps(requests[previous_calls]["messages"])
        if driver == "claude_embedded" and recovery != "quiet-recovery":
            assert json.dumps(requests[-1]["messages"]).count("already recorded") == 2
        await db.refresh(work)
        [stored] = work.data["_agent_run_checkpoint"]["data"]["effects"]
        assert stored["operation_id"] == str(operation_id) and stored["status"] == "completed"
        assert stored["result"]["stdout"] == "Exact synthetic receipt"
        assert stored["result"]["status"] == ("running" if recovery == "running-start" else "completed")
        saved = work.get_execution_result()
        assert saved is not None
        for trace in (result.messages, saved.messages):
            assert any(message.type == "tool" and str(operation_id) in json.dumps(message.tool_result)
                       for message in trace)
            assert any(message.type == "tool" and "Exact synthetic receipt" in
                       (message.content + json.dumps(message.tool_result)) for message in trace)
        recovered_calls = (await db.scalars(select(LLMCall).where(LLMCall.work_attempt_id == resumed.attempt_id))).all()
        assert len(recovered_calls) == len(requests) - previous_calls > 0
        assert {call.upstream_request_id for call in recovered_calls} == set(receipts[previous_calls:])
        assert all(call.work_id == work.id and call.agent_run_id == request.run_id for call in recovered_calls)
    else:
        assert len(requests) == previous_calls
        await db.refresh(work)
        assert work.data["_agent_run_checkpoint"]["data"]["effects"][0]["status"] in {"started", "outcome_unknown"}
    assert list(workspace.iterdir()) == []


@pytest.mark.asyncio
@pytest.mark.parametrize("driver", ["internal", "claude_embedded"], ids=["pydantic", "claude"])
@pytest.mark.parametrize("completed", [False, True], ids=["model-in-progress", "result-saved-before-worker-loss"])
async def test_embedded_work_recovers_worker_loss_without_a_tool_effect(
    runtime, committed_database, monkeypatch, tmp_path, completed, driver,
):
    from app.agent import has_resumable_run_checkpoint

    db, model, requests, mode = runtime
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "WORK_AGENT_MAX_REQUESTS", 2)
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", tmp_path)
    monkeypatch.setattr(scheduler, "wake", lambda *_args, **_kwargs: None)
    monkeypatch.setattr(scheduler, "_last_lease_recovery", 0.0)
    gate = asyncio.Event()
    if completed:
        gate.set()
    receipts, closed = [], set()
    mode.update(concurrent=True, partial_gate=gate, chat_response_ids=receipts, closed_streams=closed)
    user = User(email=f"work-recovery-{uuid4()}@example.test", hashed_password="unused")
    profile = LlmProfile(label="Synthetic recovery without effects", text_standard_llm_id=model.id)
    db.add_all([user, profile])
    await db.flush()
    agent = Agent(code=f"pure-recovery-{uuid4().hex}", user_id=user.id, first_name="Synthetic",
                  last_name="Recovery", title_id=await db.scalar(select(Title.id).limit(1)), profile_id=profile.id,
                  agent_driver=driver)
    db.add(agent)
    await db.flush()
    work = Work(label="Synthetic read-only work", objective="Return a short synthetic answer without using tools.",
                agent=agent, requester_user_id=user.id, status=WorkStatus.EXEC, effort="standard",
                ai=True, lease_token=uuid4(), lease_owner="lost-worker", attempt_count=1,
                lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5))
    db.add(work)
    await db.flush()
    db.add(WorkAttempt(work_id=work.id, attempt_number=1, phase=WorkStatus.DISPATCH.value,
                       worker_id=work.lease_owner, lease_token=work.lease_token))
    await db.commit()
    await db.refresh(agent, attribute_names=["title"])
    original = await build_run_request(work)
    await db.commit()
    emitted = asyncio.Event()
    lost = False

    async def save_while_worker_is_live(checkpoint):
        if not lost:
            await original.save_checkpoint(checkpoint)

    interrupted = replace(original, control=replace(original.control, save_checkpoint=save_while_worker_is_live))

    async def abandon_before_work_result():
        async with aclosing(stream(interrupted)) as events:
            async for event in events:
                if event.result is not None:
                    assert event.result.success
                    emitted.set()
                    await asyncio.Future()

    async with _gateway(monkeypatch), asyncio.timeout(35):
        worker = asyncio.create_task(abandon_before_work_result())
        try:
            if completed:
                await emitted.wait()
            else:
                partial = select(LLMCallEvent.id).join(LLMCall).where(
                    LLMCall.work_id == work.id, LLMCallEvent.payload["message"]["type"].astext == "text",
                ).limit(1)
                while not worker.done():
                    async with get_db_session() as reader:
                        if await reader.scalar(partial) is not None:
                            break
                    await asyncio.sleep(0.01)
                else:
                    await worker
                    pytest.fail("The original worker never reached the first provider text.")
            assert len(requests) == 1
        finally:
            # A lost process cannot make its shutdown checkpoint durable.
            lost = True
            worker.cancel()
            try:
                with pytest.raises(asyncio.CancelledError):
                    await worker
                async with asyncio.timeout(6):
                    while not closed:
                        await asyncio.sleep(0.02)
            finally:
                gate.set()
            assert closed == set(receipts)
        await db.refresh(work)
        work.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
        await db.commit()
        await scheduler._recover_expired_leases()
        await db.refresh(work)
        assert work.status == WorkStatus.DISPATCH
        assert has_resumable_run_checkpoint(work)
        checkpoint = work.data["_agent_run_checkpoint"]
        assert checkpoint["driver_code"] == driver and checkpoint["data"]["effects"] == []
        assert checkpoint["status"] == ("completed" if completed else "running")
        monkeypatch.setattr(runtime_settings, "WORK_AGENT_MAX_REQUESTS", 1)
        work.next_attempt_at = None
        await db.commit()
        claim = await scheduler._claim_specific(work.id, priority=0)
        assert claim is not None
        work_id, phase, _priority, _agent_id, lease = claim
        await scheduler._run_claimed_action(work_id, phase, lease)
        await db.refresh(work)
    assert work.status == WorkStatus.SUCCESS and work.get_execution_result().result == "Bonjour !"
    assert len(requests) == (1 if completed else 2)
    calls = (await db.scalars(select(LLMCall).where(LLMCall.work_id == work.id).order_by(LLMCall.started_at))).all()
    assert len(calls) == len(requests)
    assert calls[-1].upstream_request_id == receipts[-1] and calls[-1].status == "completed"
    assert all(call.agent_run_id == original.run_id for call in calls)
    assert calls[0].work_attempt_id == original.attempt_id
    if completed:
        assert calls[0].cost > 0 and work.cost == pytest.approx(calls[0].cost)
    else:
        assert calls[0].status == "cancelled" and calls[1].work_attempt_id != original.attempt_id
    assert list(tmp_path.iterdir()) == []


@pytest.mark.asyncio
@pytest.mark.parametrize("driver", ["internal", "claude_embedded"], ids=["pydantic", "claude"])
@pytest.mark.parametrize("boundary", ["before-journal", "waiting-for-provider", "after-dispatch"])
async def test_embedded_preserves_provider_lineage_when_the_work_attempt_is_replaced(
    runtime, committed_database, monkeypatch, tmp_path, driver, boundary,
):
    from app.agent import HarnessExecutionError
    from app.agent.contracts import StaleAgentRunError
    from app.llm import llm_call_service, provider_scheduler

    db, model, requests, mode = runtime
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", tmp_path)
    receipts, closed = [], set()
    mode.update(concurrent=True, chat_response_ids=receipts, closed_streams=closed)

    user = User(email=f"stale-inference-{uuid4()}@example.test", hashed_password="unused")
    profile = LlmProfile(label="Synthetic frozen model", text_standard_llm_id=model.id)
    db.add_all([user, profile])
    await db.flush()
    agent = Agent(code=f"frozen-attempt-{uuid4().hex}", user_id=user.id, first_name="Synthetic", last_name="Attempt",
                  title_id=await db.scalar(select(Title.id).limit(1)), profile_id=profile.id, agent_driver=driver)
    db.add(agent)
    await db.flush()
    expiration = datetime.now(timezone.utc) + timedelta(minutes=5)
    work = Work(label="Synthetic frozen inference", objective="Reply with a short synthetic answer.",
                agent=agent, requester_user_id=user.id, status=WorkStatus.EXEC, effort="standard",
                lease_token=uuid4(), lease_owner="old-inference-worker", lease_expires_at=expiration, attempt_count=1)
    db.add(work)
    await db.flush()
    first = WorkAttempt(work_id=work.id, attempt_number=1, phase="EXEC", worker_id=work.lease_owner,
                        lease_token=work.lease_token)
    db.add(first)
    await db.commit()
    await db.refresh(agent, attribute_names=["title"])
    old = await build_run_request(work)
    await db.commit()

    reached, release = asyncio.Event(), asyncio.Event()
    after_dispatch = boundary == "after-dispatch"
    if after_dispatch:
        mode["partial_gate"] = release
    else:
        target, method = ((llm_call_service, "create_running_call") if boundary == "before-journal"
                          else (provider_scheduler, "acquire_call"))
        original = getattr(target, method)

        async def wait_for_replacement(*args, **kwargs):
            if not reached.is_set():
                reached.set()
                await release.wait()
            return await original(*args, **kwargs)

        monkeypatch.setattr(target, method, wait_for_replacement)

    async def collect(request):
        async with aclosing(stream(request)) as events:
            return [event async for event in events if event.result is not None]

    async with _gateway(monkeypatch), asyncio.timeout(45):
        worker = asyncio.create_task(collect(old))
        try:
            if after_dispatch:
                async with asyncio.timeout(12):
                    while not requests:
                        await asyncio.sleep(0.01)
                [running] = (await db.scalars(select(LLMCall).where(LLMCall.work_id == work.id))).all()
                assert running.status == "running" and running.work_attempt_id == old.attempt_id
            else:
                await asyncio.wait_for(reached.wait(), 12)
                assert requests == []
            await db.refresh(work)
            await db.refresh(first)
            first.status, first.finished_at = "RETRY", datetime.now(timezone.utc)
            work.lease_token, work.lease_owner, work.attempt_count = uuid4(), "replacement-inference-worker", 2
            replacement = WorkAttempt(work_id=work.id, attempt_number=2, phase="EXEC", worker_id=work.lease_owner,
                                      lease_token=work.lease_token)
            db.add(replacement)
            await db.commit()
            await db.refresh(agent, attribute_names=["title"])
            current = await build_run_request(work)
            await db.commit()
            assert current.run_id == old.run_id and current.attempt_id != old.attempt_id
        finally:
            release.set()
            try:
                stale_outcome = await worker
            except (HarnessExecutionError, StaleAgentRunError):
                stale_outcome = []
        assert not any(event.result.success for event in stale_outcome)
        assert len(requests) == int(after_dispatch)
        [finished] = await collect(current)
        assert finished.result.success and finished.result.result == "Bonjour !"

    assert len(requests) == (2 if after_dispatch else 1)
    calls = (await db.scalars(select(LLMCall).where(LLMCall.work_id == work.id)
                             .order_by(LLMCall.started_at).execution_options(populate_existing=True))).all()
    assert [call.upstream_request_id for call in calls] == receipts
    assert [call.agent_run_id for call in calls] == [current.run_id] * len(calls)
    assert [call.requester_user_id for call in calls] == [user.id] * len(calls)
    assert current.attempt_id == replacement.id
    assert [call.work_attempt_id for call in calls] == ([old.attempt_id, current.attempt_id] if after_dispatch
                                                       else [current.attempt_id])
    assert closed == set(receipts)
    assert all(call.completed_at is not None for call in calls)
    assert calls[-1].status == "completed"
    if after_dispatch:
        # A stale progress write can close the old SDK stream before the provider's
        # terminal chunk arrives. Either outcome must stay on the original attempt.
        assert calls[0].status in {"cancelled", "completed"}


@pytest.mark.asyncio
@pytest.mark.parametrize("driver", ["internal", "claude_embedded"], ids=["pydantic", "claude"])
@pytest.mark.parametrize("scenario", [
    "confirmed", "text-confirmed", "unconfirmed", "text-unconfirmed", "before-creation", "after-commit",
    "document-removed", "unconfirmed-document-removed", "tool-disabled", "unconfirmed-tool-disabled",
    "tool-budget", "approved-budget", "explicit-default", "unconfirmed-ignored-argument", "changed-content",
    "live-link-error", "live-link-unavailable", "live-text-link-unavailable", "live-missing-receipt", "live-tool-disabled",
])
async def test_embedded_resumes_a_durable_document_creation_without_creating_it_twice(
    runtime, committed_database, monkeypatch, tmp_path, scenario, driver,
):
    from app.agent import HarnessCheckpointError, has_resumable_run_checkpoint
    from app.document import Document
    from app.file_share import ResourceContext, recover_native_file_creation, resource_create
    from app.services import resource_effects
    from app.work import parse_working_set

    db, model, requests, mode = runtime
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", tmp_path)
    approved = scenario == "approved-budget"
    capped = scenario in {"tool-budget", "approved-budget"}
    if capped:
        monkeypatch.setattr(runtime_settings, "WORK_AGENT_MAX_TOOL_CALLS", 1)
    user = User(email=f"creation-recovery-{uuid4()}@example.test", hashed_password="unused")
    profile = LlmProfile(label="Synthetic document recovery", text_standard_llm_id=model.id)
    db.add_all([user, profile])
    await db.flush()
    if approved:
        privilege = await db.scalar(select(Privilege).where(Privilege.code == "PERMISSION_DECIDE"))
        role = Role(code=f"document-recovery-{uuid4().hex}", privileges=[privilege])
        db.add(role)
        await db.flush()
        db.add(Assignment(user_id=user.id, role_id=role.id))
    agent = Agent(code=f"creation-recovery-{uuid4().hex}", user_id=user.id, first_name="Synthetic", last_name="Document",
                  title_id=await db.scalar(select(Title.id).limit(1)), profile_id=profile.id, agent_driver=driver)
    db.add(agent)
    await db.flush()
    files = await db.scalar(select(ServiceModel).where(ServiceModel.code == "file_sharing"))
    connection = Connection(agent_id=agent.id, service_id=files.id, active=True)
    db.add(connection)
    await db.flush()
    policy = ConnectionFunctionState(connection_id=connection.id, function_name="file_create",
                                     state="ask" if approved else "enabled", enabled=True)
    work = Work(label="Synthetic confirmed document creation", objective="Create the synthetic inventory once.",
                agent=agent, requester_user_id=user.id, status=WorkStatus.EXEC, effort="standard",
                lease_token=uuid4(), lease_owner="before-interruption", attempt_count=1,
                lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5))
    db.add_all([policy, work])
    await db.flush()
    db.add(WorkAttempt(work_id=work.id, attempt_number=1, phase="EXEC", worker_id=work.lease_owner,
                       lease_token=work.lease_token))
    await db.commit()
    await db.refresh(agent, attribute_names=["title"])
    request = await build_run_request(work)
    await db.commit()
    title = "Synthetic receipt inventory"
    text_document = scenario in {"text-confirmed", "text-unconfirmed", "live-text-link-unavailable"}
    before_creation = scenario == "before-creation"
    before_working_set = scenario == "after-commit"
    changed_content = scenario == "changed-content"
    live_failure = scenario.startswith("live-")
    link_unavailable = scenario in {"live-link-unavailable", "live-text-link-unavailable"}
    revoke_tool = scenario == "live-tool-disabled"
    proof_missing = scenario == "live-missing-receipt" or revoke_tool
    missing_receipt = scenario.startswith("unconfirmed") or scenario in {"text-unconfirmed", "after-commit"}
    resource = Document if text_document else Dataset
    scheme = "document" if text_document else "data"
    arguments = {"path": f"{scheme}://", "name": title, "content": "<p>42</p>" if text_document else '{"stock":42}'}
    replacement_title = "Synthetic second inventory"
    reached = asyncio.Event()
    lost = False
    continuing = False
    proposal_sent = False
    retry_proposed = False
    failed_operations = []

    if live_failure:
        from app.file_share import mcp as file_tools
        from app.services.contracts import current_tool_execution

        if scenario == "live-missing-receipt":
            async def fail_before_creation(*args, **kwargs):
                execution = current_tool_execution()
                assert execution is not None
                failed_operations.append(execution.operation_id)
                raise OSError("Synthetic loss before creation")

            monkeypatch.setattr(file_tools, "resource_create", fail_before_creation)
        else:
            record_tool_resources = resource_effects.record_tool_resources

            async def fail_after_commit(ctx, tool_name, arguments, result):
                if tool_name == "file_create":
                    execution = current_tool_execution()
                    assert execution is not None
                    failed_operations.append(execution.operation_id)
                    if revoke_tool:
                        async with get_db_session() as policy_db:
                            configured = await policy_db.get(ConnectionFunctionState, policy.id)
                            assert configured is not None
                            configured.state, configured.enabled = "disabled", False
                    if len(failed_operations) == 1 or link_unavailable:
                        raise OSError("Synthetic working-set write failure")
                await record_tool_resources(ctx, tool_name, arguments, result)

            monkeypatch.setattr(resource_effects, "record_tool_resources", fail_after_commit)

    if before_working_set:
        record_tool_resources = resource_effects.record_tool_resources

        async def hold_after_commit(ctx, tool_name, arguments, result):
            if tool_name == "file_create" and not lost:
                reached.set()
                await asyncio.Future()
            await record_tool_resources(ctx, tool_name, arguments, result)

        monkeypatch.setattr(resource_effects, "record_tool_resources", hold_after_commit)

    async def hold_at_receipt(checkpoint):
        if lost:
            return
        effects = checkpoint.data["effects"]
        if before_creation and effects and effects[-1]["status"] == "started":
            await request.save_checkpoint(checkpoint)
            reached.set()
            await asyncio.Future()
        if not effects or effects[-1]["status"] != "completed":
            await request.save_checkpoint(checkpoint)
            return
        if not missing_receipt:
            await request.save_checkpoint(checkpoint)
        reached.set()
        await asyncio.Future()

    def choose_tools(body):
        nonlocal proposal_sent, retry_proposed
        if before_creation and continuing:
            return []
        tool_name = "file_create" if driver == "internal" else "mcp__galaris__file_create"
        offered_tools = {tool["function"]["name"] for tool in body.get("tools", [])}
        if tool_name not in offered_tools:
            return []
        if proposal_sent:
            if proof_missing and not retry_proposed:
                retry_proposed = True
                return [("unsafe-retry", tool_name, arguments)]
            return []
        proposal_sent = True
        tool_arguments = {**arguments, "name": replacement_title} if continuing and capped else arguments
        if continuing and scenario == "explicit-default":
            tool_arguments = {**arguments, "encoding": "utf-8"}
        if continuing and scenario == "unconfirmed-ignored-argument":
            tool_arguments = {**arguments, "unused_parameter": "ignored"}
        if continuing and changed_content:
            tool_arguments = {**arguments, "content": '{"stock":43}'}
        call_id = "resumed-file-request" if continuing else "initial-file-request"
        return [(call_id, tool_name, tool_arguments)]

    async def collect(request):
        return [event async for event in stream(request)]

    receipts = []
    mode.update(concurrent=True, tool_calls_for=choose_tools, chat_response_ids=receipts)
    async with _gateway(monkeypatch), asyncio.timeout(30):
        documents = select(resource).where(resource.owner_agent_id == agent.id, resource.title == title)
        if live_failure:
            from app.agent import HarnessExecutionError
            from app.work import file_links
            from app.work.models import WorkFileLinkRepair

            try:
                [result] = [event.result for event in await collect(request) if event.result is not None]
            except HarnessExecutionError as blocked:
                assert proof_missing
                failure = blocked.failure
            else:
                failure = result.failure
            await db.refresh(work)
            [effect] = work.data["_agent_run_checkpoint"]["data"]["effects"]
            operation_id = UUID(effect["operation_id"])
            if proof_missing:
                assert failure is not None and failure.code == "effect_unknown"
                assert effect["status"] == "outcome_unknown"
                assert has_resumable_run_checkpoint(work)
                assert failed_operations == [operation_id]
                created = await db.scalar(documents)
                if revoke_tool:
                    assert created is not None
                    assert all(f"{scheme}://{created.id}" not in json.dumps(body["messages"]) for body in requests)
                    assert await file_links.process_work_file_links() == 1
                    await db.refresh(work)
                    assert f"{scheme}://{created.id}" not in {item.reference for item in parse_working_set(work).active()}
                else:
                    assert created is None
                assert await db.scalar(select(WorkFileLinkRepair).where(WorkFileLinkRepair.work_id == work.id)) is None
                return
            assert failure is None and result.success
            [created] = (await db.scalars(documents)).all()
            uri = f"{scheme}://{created.id}"
            assert effect["status"] == "completed"
            assert failed_operations == [operation_id, operation_id]
            assert any(message.type == "tool" and message.success and uri in json.dumps(message.tool_result)
                       for message in result.messages)
            assert any(uri in json.dumps(body["messages"]) for body in requests[1:])
            linked = {item.reference for item in parse_working_set(work).active()}
            assert (uri in linked) == (scenario == "live-link-error")
            pending = await db.scalar(select(WorkFileLinkRepair).where(WorkFileLinkRepair.work_id == work.id))
            if not link_unavailable:
                assert pending is None
                return

            assert pending is not None and pending.operation_uuid == operation_id
            work.status, work.lease_token, work.lease_expires_at = WorkStatus.SUCCESS, None, None
            if text_document:
                from app.agent.contracts import WorkingResource
                from app.work import upsert_working_resource

                newer = await resource_create(ResourceContext(agent.id, "internal", work.id), "document://",
                                              b"<p>Newer working document</p>", name="Synthetic newer draft")
                await upsert_working_resource(work.id, WorkingResource(
                    resource_type="memory_document", role="primary_working_document", reference=newer.uri,
                ))
            await db.commit()
            calls_before_repair = len(requests)

            async def failed_projection(*args, **kwargs):
                raise OSError("Synthetic Work working-set outage")

            with monkeypatch.context() as outage:
                outage.setattr(file_links, "record_created_file", failed_projection)
                assert await file_links.process_work_file_links() == 0
            await db.refresh(pending)
            assert pending.available_at > datetime.now(timezone.utc)
            pending.available_at = datetime.now(timezone.utc)
            await db.commit()

            assert sum(await asyncio.gather(file_links.process_work_file_links(), file_links.process_work_file_links())) == 1
            await db.refresh(work)
            working_set = parse_working_set(work)
            [restored] = [item for item in working_set.active() if item.reference == uri]
            assert restored.revision == 1 and restored.producer_work_id == work.id
            if text_document:
                assert working_set.active("primary_working_document")[0].reference == newer.uri
            assert work.status == WorkStatus.SUCCESS and len(requests) == calls_before_repair
            assert [row.id for row in (await db.scalars(documents)).all()] == [created.id]
            assert await db.scalar(select(WorkFileLinkRepair).where(WorkFileLinkRepair.work_id == work.id)) is None
            return
        if approved:
            [pending] = [event.result for event in await collect(request) if event.result is not None]
            assert pending.disposition == "waiting_for_authorization"
            [approval_id] = pending.authorization_requests
            assert await db.scalar(documents) is None
            assert await answer_action(approval_id, user_id=user.id, approved=True)
        else:
            interrupted = replace(request, control=replace(request.control, save_checkpoint=hold_at_receipt))
            worker = asyncio.create_task(collect(interrupted))
            try:
                await reached.wait()
            finally:
                lost = True
                worker.cancel()
                with pytest.raises(asyncio.CancelledError):
                    await worker
        created_before_resume = (await db.scalars(documents)).one_or_none()
        assert (created_before_resume is None) == (approved or before_creation)
        original_identity = created_before_resume.id if created_before_resume is not None else None
        await db.refresh(work)
        if before_working_set:
            assert f"{scheme}://{original_identity}" not in {item.reference for item in parse_working_set(work).active()}
        [original] = work.data["_agent_run_checkpoint"]["data"]["effects"]
        expected_status = "started" if before_creation or missing_receipt else "waiting_for_authorization" if approved else "completed"
        assert original["status"] == expected_status
        assert has_resumable_run_checkpoint(work)
        if scenario in {"document-removed", "unconfirmed-document-removed"}:
            created_before_resume.soft_delete()
        if scenario in {"tool-disabled", "unconfirmed-tool-disabled"}:
            policy.state, policy.enabled = "disabled", False
        if capped:
            monkeypatch.setattr(runtime_settings, "WORK_AGENT_MAX_TOOL_CALLS", 4)
        work.lease_token = uuid4()
        work.lease_owner = "replacement-worker"
        work.attempt_count = 2
        db.add(WorkAttempt(work_id=work.id, attempt_number=2, phase="EXEC", worker_id=work.lease_owner,
                           lease_token=work.lease_token))
        await db.commit()
        await db.refresh(agent, attribute_names=["title"])
        resumed = await build_run_request(work)
        await db.commit()
        previous_calls = len(requests)
        assert resumed.run_id == request.run_id and resumed.attempt_id != request.attempt_id
        continuing, proposal_sent = True, False
        if scenario in {"document-removed", "unconfirmed-document-removed", "tool-disabled", "unconfirmed-tool-disabled"}:
            with pytest.raises(HarnessCheckpointError) as blocked:
                await collect(resumed)
            assert blocked.value.failure.retry == "never"
            assert len(requests) == previous_calls
            return
        events = await collect(resumed)

    [result] = [event.result for event in events if event.result is not None]
    assert result.success
    creations = (await db.scalars(documents)).all()
    assert len(creations) == (2 if changed_content else 1)
    created = next(row for row in creations if approved or before_creation or row.id == original_identity)
    if not approved and not before_creation:
        assert created.id == original_identity
    uri = f"{scheme}://{created.id}"
    if missing_receipt:
        operation_id = UUID(original["operation_id"])
        ctx = ResourceContext(agent.id, "internal", work.id)
        recovered = await recover_native_file_creation(ctx, operation_id)
        assert recovered is not None and recovered.uri == uri and recovered.revision == 1
        assert await recover_native_file_creation(ResourceContext(agent.id, "internal", uuid4()), operation_id) is None
        duplicate = await resource_create(ctx, arguments["path"], arguments["content"].encode(),
                                          name=title, operation_id=operation_id)
        assert duplicate.uri == uri and duplicate.revision == 1
        assert [row.id for row in (await db.scalars(documents)).all()] == [created.id]
    assert any(uri in json.dumps(body["messages"]) for body in requests[previous_calls:])
    if capped:
        assert proposal_sent
        assert await db.scalar(select(resource.id).where(resource.owner_agent_id == agent.id,
                                                         resource.title == replacement_title)) is None
        assert resumed.limits.tool_call_limit == request.limits.tool_call_limit == 1
    elif driver == "claude_embedded" and not changed_content and not before_creation:
        assert "already recorded" in json.dumps(requests[-1]["messages"])
    elif scenario in {"explicit-default", "unconfirmed-ignored-argument"}:
        assert any(message["role"] == "tool" and message.get("tool_call_id") == "resumed-file-request"
                   and uri in json.dumps(message["content"])
                   for body in requests[previous_calls:] for message in body["messages"])
    [receipt] = [message for message in result.messages if message.type == "tool" and message.success
                 and uri in json.dumps(message.tool_result)]
    assert receipt.tool_name == "file_create"
    await db.refresh(work)
    if before_working_set:
        assert uri in {item.reference for item in parse_working_set(work).active()}
    stored, *later_effects = work.data["_agent_run_checkpoint"]["data"]["effects"]
    assert stored["operation_id"] == original["operation_id"]
    assert len(later_effects) == (1 if changed_content else 0)
    if before_creation:
        assert stored["status"] == "completed" and stored["tool_call_id"] == original["tool_call_id"]
        recovered = await recover_native_file_creation(ResourceContext(agent.id, "internal", work.id), UUID(original["operation_id"]))
        assert recovered is not None and recovered.uri == uri
    if changed_content:
        [second] = later_effects
        assert second["operation_id"] != original["operation_id"]
        second_uri = f"{scheme}://{next(row.id for row in creations if row.id != original_identity)}"
        assert any(message.type == "tool" and message.success and second_uri in json.dumps(message.tool_result)
                   for message in result.messages)
    calls = (await db.scalars(select(LLMCall).where(LLMCall.work_attempt_id == resumed.attempt_id))).all()
    assert len(calls) == len(requests) - previous_calls > 0
    assert {call.upstream_request_id for call in calls} == set(receipts[previous_calls:])
    assert all(call.work_id == work.id and call.agent_run_id == request.run_id for call in calls)


@pytest.mark.asyncio
@pytest.mark.parametrize("driver", ["internal", "claude_embedded"])
@pytest.mark.parametrize("scenario", [
    "receipt", "unclaimed", "claimed", "legacy", "approval", "approval-before-checkpoint", "newly-required-approval",
])
async def test_embedded_recovers_mcp_calls_across_dispatch_boundaries(
    runtime, committed_database, monkeypatch, tmp_path, driver, scenario,
):
    from app.agent import HarnessCheckpointError, has_resumable_run_checkpoint
    from app.file_share import ResourceContext, resource_create
    from app.services import mcp_authorization
    from app.services.contracts import ToolExecutionContext, tool_execution
    from app.services.facade import recover_work_mcp_receipt, work_mcp_dispatch_status

    db, model, requests, mode = runtime
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", tmp_path)
    if scenario == "unclaimed":
        monkeypatch.setattr(runtime_settings, "WORK_AGENT_MAX_TOOL_CALLS", 1)
    user = User(email=f"mcp-receipt-{uuid4().hex}@example.test", hashed_password="unused")
    profile = LlmProfile(label="Synthetic MCP recovery", text_standard_llm_id=model.id)
    db.add_all([user, profile])
    await db.flush()
    agent = Agent(code=f"mcp-receipt-{uuid4().hex}", user_id=user.id, first_name="Synthetic", last_name="MCP",
                  title_id=await db.scalar(select(Title.id).limit(1)), profile_id=profile.id, agent_driver=driver)
    db.add(agent)
    await db.flush()
    connection = Connection(agent_id=agent.id, active=True,
                           service_id=await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "file_sharing")))
    db.add(connection)
    await db.flush()
    work = Work(label="Synthetic MCP copy", objective="Copy the synthetic dataset once.", agent=agent,
                requester_user_id=user.id, status=WorkStatus.EXEC, effort="standard", attempt_count=1,
                lease_token=uuid4(), lease_owner="first-worker", lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5))
    db.add_all([work, ConnectionFunctionState(connection_id=connection.id, function_name="file_copy",
                                             state="enabled", enabled=True)])
    await db.flush()
    db.add(WorkAttempt(work_id=work.id, attempt_number=1, phase="EXEC", worker_id=work.lease_owner,
                       lease_token=work.lease_token))
    await db.commit()
    args = {"source": (await resource_create(ResourceContext(agent.id, "internal"), "data://", b'{"stock":42}',
                                            name="Synthetic MCP inventory")).uri, "destination": "data://"}
    await db.refresh(agent, attribute_names=["title"])
    initial = await build_run_request(work)
    await db.commit()
    reached = asyncio.Event()
    proposal = 0
    acknowledged = scenario == "receipt"

    if scenario == "claimed":
        authorize_native_call = mcp_authorization.authorize_native_call

        async def interrupt_after_claim(ctx, definition, arguments, **kwargs):
            result = await authorize_native_call(ctx, definition, arguments, **kwargs)
            if definition.name == "file_copy":
                reached.set()
                await asyncio.Future()
            return result

        monkeypatch.setattr(mcp_authorization, "authorize_native_call", interrupt_after_claim)

    if scenario in {"approval", "approval-before-checkpoint", "newly-required-approval"}:
        policy = await db.scalar(select(ConnectionFunctionState).where(
            ConnectionFunctionState.connection_id == connection.id,
            ConnectionFunctionState.function_name == "file_copy",
        ))
        assert policy is not None
        if scenario != "newly-required-approval":
            policy.state, policy.enabled = "ask", False
        privilege = await db.scalar(select(Privilege).where(Privilege.code == "PERMISSION_DECIDE"))
        role = Role(code=f"synthetic-recovery-approver-{uuid4().hex}", privileges=[privilege])
        db.add(role)
        await db.flush()
        db.add(Assignment(user_id=user.id, role_id=role.id))
        await db.commit()

    async def interrupt(checkpoint):
        effects = checkpoint.data["effects"]
        if scenario == "approval-before-checkpoint" and effects and effects[-1]["status"] == "waiting_for_authorization":
            reached.set()
            await asyncio.Future()
        if scenario in {"receipt", "unclaimed", "legacy", "newly-required-approval"} and effects and effects[-1]["status"] == (
            "completed" if acknowledged else "started"
        ):
            if not acknowledged:
                if scenario == "legacy":
                    effects[-1].pop("mcp_dispatch_attempt", None)
                await initial.save_checkpoint(checkpoint)
            reached.set()
            await asyncio.Future()
        await initial.save_checkpoint(checkpoint)

    def choose_tools(body):
        nonlocal proposal
        name = "file_copy" if driver == "internal" else "mcp__galaris__file_copy"
        if proposal != 0 or name not in {tool["function"]["name"] for tool in body.get("tools", [])}:
            return []
        proposal += 1
        return [(f"synthetic-copy-{len(requests)}", name, args)]

    async def collect(request):
        return [event.result async for event in stream(request) if event.result is not None]

    mode.update(concurrent=True, tool_calls_for=choose_tools)
    async with _gateway(monkeypatch), asyncio.timeout(30):
        interrupted = replace(initial, control=replace(initial.control, save_checkpoint=interrupt))
        if scenario == "approval":
            [waiting] = await collect(interrupted)
            assert waiting.disposition == "waiting_for_authorization"
        else:
            worker = asyncio.create_task(collect(interrupted))
            try:
                await reached.wait()
            finally:
                worker.cancel()
                with pytest.raises(asyncio.CancelledError):
                    await worker
        await db.refresh(work)
        [effect] = work.data["_agent_run_checkpoint"]["data"]["effects"]
        assert effect["status"] == ("waiting_for_authorization" if scenario == "approval" else "started")
        assert has_resumable_run_checkpoint(work)
        operation_id = UUID(effect["operation_id"])
        assert bool(await recover_work_mcp_receipt(agent.id, work.id, "file_copy", operation_id)) is acknowledged
        assert await work_mcp_dispatch_status(agent.id, work.id, "file_copy", operation_id) == (
            "acknowledged" if acknowledged else "claimed" if scenario == "claimed" else "unclaimed"
        )
        assert await recover_work_mcp_receipt(agent.id, work.id, "file_create", operation_id) is None
        assert await recover_work_mcp_receipt(agent.id, uuid4(), "file_copy", operation_id) is None
        copies = select(Dataset.id).where(Dataset.owner_agent_id == agent.id,
                                         Dataset.id != UUID(args["source"].removeprefix("data://")))
        before = (await db.scalars(copies)).all()
        assert len(before) == int(acknowledged)

        work.lease_token = uuid4()
        work.lease_owner = "replacement-worker"
        work.attempt_count = 2
        if scenario == "newly-required-approval":
            policy.state, policy.enabled = "ask", False
        db.add(WorkAttempt(work_id=work.id, attempt_number=2, phase="EXEC", worker_id=work.lease_owner,
                           lease_token=work.lease_token))
        await db.commit()
        await db.refresh(agent, attribute_names=["title"])
        resumed = await build_run_request(work)
        await db.commit()
        previous_calls = len(requests)
        proposal = 0
        if scenario == "unclaimed":
            from app.harness.mcp_toolset import build_mounted_mcp_client, work_mcp_dispatch_claim

            old_origin = EmbeddedWorkInference(agent_id=agent.id, work_id=work.id, attempt_id=initial.attempt_id,
                run_id=initial.run_id, model_id=model.id, model_code=model.code)
            old_mount = await build_mounted_mcp_client(agent.id, work_id=work.id, include_effects=True,
                resources={"claim_mcp_dispatch": work_mcp_dispatch_claim(old_origin)})
            stale = ToolExecutionContext(operation_id, "file_copy", track_mcp_dispatch=True)
            async with old_mount.client:
                with tool_execution(stale):
                    call = await old_mount.client.call_tool("file_copy", args)
            assert call.is_error and stale.permission_rejected
            assert await work_mcp_dispatch_status(agent.id, work.id, "file_copy", operation_id) == "unclaimed"
        if scenario in {"receipt", "unclaimed"}:
            if not acknowledged:
                proposal = 1  # The harness must dispatch before any new model call.
            [result] = await collect(resumed)
            assert result.success
            assert proposal == 1 and len(requests) > previous_calls
            if not acknowledged:
                assert await recover_work_mcp_receipt(agent.id, work.id, "file_copy", operation_id) is not None
                [stored] = (await db.get(Work, work.id, populate_existing=True)).data["_agent_run_checkpoint"]["data"]["effects"]
                assert stored["tool_call_id"] == effect["tool_call_id"] and stored["operation_id"] == str(operation_id)
                assert stored["arguments"] == effect["arguments"]
            evidence = str(operation_id) if acknowledged else effect["tool_call_id"]
            assert any(evidence in json.dumps(body["messages"]) for body in requests[previous_calls:])
            if acknowledged:
                assert any(message.type == "tool" and message.success and message.tool_name == "file_copy"
                           and str(operation_id) in json.dumps(message.tool_result) for message in result.messages)
        elif scenario in {"claimed", "legacy"}:
            with pytest.raises(HarnessCheckpointError):
                await collect(resumed)
            assert len(requests) == previous_calls
        elif scenario in {"approval-before-checkpoint", "newly-required-approval"}:
            approvals = select(ActionAuthorization.id).where(ActionAuthorization.agent_id == agent.id)
            previous_approvals = (await db.scalars(approvals)).all()
            [waiting] = await collect(resumed)
            assert waiting.disposition == "waiting_for_authorization"
            [approval_id] = (await db.scalars(approvals)).all()
            assert previous_approvals == ([approval_id] if scenario == "approval-before-checkpoint" else [])
            assert waiting.authorization_requests == [approval_id] and len(requests) == previous_calls
            await db.refresh(work)
            [stored] = work.data["_agent_run_checkpoint"]["data"]["effects"]
            assert stored["operation_id"] == str(operation_id) and stored["tool_call_id"] == effect["tool_call_id"]
        else:
            approval = await db.scalar(select(ActionAuthorization).where(ActionAuthorization.agent_id == agent.id))
            assert approval is not None and await answer_action(approval.id, user_id=user.id, approved=True)

            async def interrupt_approved_dispatch(checkpoint):
                if checkpoint.data["effects"][-1]["status"] == "started":
                    await resumed.save_checkpoint(checkpoint)
                    reached.set()
                    await asyncio.Future()
                await resumed.save_checkpoint(checkpoint)

            worker = asyncio.create_task(collect(replace(resumed, control=replace(
                resumed.control, save_checkpoint=interrupt_approved_dispatch,
            ))))
            try:
                await reached.wait()
            finally:
                worker.cancel()
                with pytest.raises(asyncio.CancelledError):
                    await worker
            await db.refresh(work)
            work.lease_token = uuid4()
            work.lease_owner = "third-worker"
            work.attempt_count = 3
            db.add(WorkAttempt(work_id=work.id, attempt_number=3, phase="EXEC", worker_id=work.lease_owner,
                               lease_token=work.lease_token))
            await db.commit()
            await db.refresh(agent, attribute_names=["title"])
            third = await build_run_request(work)
            await db.commit()
            proposal = 1  # Continuation must call the approved operation itself.
            [result] = await collect(third)
            assert result.success
            assert await recover_work_mcp_receipt(agent.id, work.id, "file_copy", operation_id) is not None
        after = (await db.scalars(copies)).all()
        if scenario in {"unclaimed", "approval"}:
            assert len(after) == 1
            if scenario == "unclaimed":
                assert f"data://{after[0]}" in json.dumps(requests[previous_calls]["messages"])
        else:
            assert after == before


@pytest.mark.asyncio
@pytest.mark.parametrize("driver", ["internal", "claude_embedded"])
@pytest.mark.parametrize("delivery_state", ["sent", "remote-sent", "unconfirmed", "changed-account"])
async def test_work_recovers_a_lost_mail_result_without_resubmitting(
    runtime, committed_database, monkeypatch, tmp_path, driver, delivery_state,
):
    from email import policy
    from email.parser import BytesParser
    from unittest.mock import Mock

    from app.agent import HarnessCheckpointError
    from app.connection import facade as connections
    from app.services.facade import recover_work_mcp_receipt
    from bridge.mail import connection_service as mail_connections, service as mail
    from bridge.mail.models import MailOutboundDelivery
    from bridge.mail.tests.test_service import _config, _persist_connection

    db, model, requests, mode = runtime
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", tmp_path)
    user = User(email=f"mail-recovery-{uuid4().hex}@example.test", hashed_password="unused")
    profile = LlmProfile(label="Synthetic Mail recovery", text_standard_llm_id=model.id)
    db.add_all([user, profile])
    await db.flush()
    connection_id, agent_id = await _persist_connection(db, user_id=user.id)
    agent = await db.get(Agent, agent_id)
    agent.profile_id, agent.agent_driver = profile.id, driver
    await connections.set_connection_function_state(connection_id, "mail_send", "enabled")
    work = Work(label="Synthetic Mail effect", objective="Send a synthetic email once.", agent=agent,
                requester_user_id=user.id, status=WorkStatus.EXEC, effort="standard", attempt_count=1,
                lease_token=uuid4(), lease_owner="first-mail-worker",
                lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5))
    db.add(work)
    await db.flush()
    db.add(WorkAttempt(work_id=work.id, attempt_number=1, phase="EXEC", worker_id=work.lease_owner,
                       lease_token=work.lease_token))
    await db.commit()
    await db.refresh(agent, attribute_names=["title"])
    request = await build_run_request(work)
    await db.commit()

    config = _config(connection_id, agent_id=agent_id).model_copy(update={"sent_mailbox": "Sent"})

    async def resolve_connection(identifier, *, require_active=False):
        assert identifier == connection_id and require_active
        return config

    monkeypatch.setattr(mail, "resolve_connection", resolve_connection)
    monkeypatch.setattr(mail_connections, "resolve_connection", resolve_connection)
    mailbox = {}

    def send(raw, *, sender, recipients):
        if delivery_state == "remote-sent":
            message_id = BytesParser(policy=policy.default).parsebytes(raw)["Message-ID"]
            mailbox[str(message_id)] = raw
        if delivery_state != "sent":
            raise OSError("Synthetic lost SMTP acknowledgement")
        return 1, 0

    smtp = Mock(side_effect=send)
    sent_lookup = Mock(side_effect=lambda folder, identifier: folder == "Sent" and identifier in mailbox)
    list_mailboxes = Mock(side_effect=AssertionError("The Sent folder is already configured"))
    monkeypatch.setattr(mail.SmtpClient, "send", smtp)
    monkeypatch.setattr(mail.ImapClient, "message_id_exists", sent_lookup)
    monkeypatch.setattr(mail.ImapClient, "status", list_mailboxes)
    monkeypatch.setattr(mail.ImapClient, "store_sent_message", lambda *_args, **_kwargs: "Sent")
    submit_delivery = mail._submit_delivery
    reached = asyncio.Event()

    async def lose_response(config, delivery):
        await submit_delivery(config, delivery)
        reached.set()
        await asyncio.Future()

    monkeypatch.setattr(mail, "_submit_delivery", lose_response)
    call_id = "synthetic-mail-effect"
    key = "synthetic-mail-once"
    args = {"to": ["recipient@example.org"], "subject": "Synthetic mail", "body": "Synthetic body",
            "idempotency_key": key, "service_code": "mail-idempotency-test"}
    proposed = False

    def choose_tools(body):
        nonlocal proposed
        name = "mail_send" if driver == "internal" else "mcp__galaris__mail_send"
        if proposed or name not in {tool["function"]["name"] for tool in body.get("tools", [])}:
            return []
        proposed = True
        return [(call_id, name, args)]

    async def collect(run):
        return [event.result async for event in stream(run) if event.result is not None]

    mode.update(concurrent=True, tool_calls_for=choose_tools)
    async with _gateway(monkeypatch), asyncio.timeout(30):
        worker = asyncio.create_task(collect(request))
        entered = asyncio.create_task(reached.wait())
        try:
            await asyncio.wait((worker, entered), return_when=asyncio.FIRST_COMPLETED)
            if worker.done():
                await worker
                pytest.fail("The synthetic SMTP operation was never reached")
        finally:
            entered.cancel()
            await asyncio.gather(entered, return_exceptions=True)
            if not worker.done():
                worker.cancel()
                with pytest.raises(asyncio.CancelledError):
                    await worker
        smtp.assert_called_once()
        sent_lookup.assert_not_called()
        await db.refresh(work)
        [effect] = work.data["_agent_run_checkpoint"]["data"]["effects"]
        operation_id = UUID(effect["operation_id"])
        assert effect["status"] == "started" and effect["mcp_receipt"] is True
        assert await recover_work_mcp_receipt(agent_id, work.id, "mail_send", operation_id) is None
        delivery_query = select(MailOutboundDelivery).where(MailOutboundDelivery.idempotency_key == key)
        delivery = await db.scalar(delivery_query)
        assert delivery.status == ("sent" if delivery_state == "sent" else "uncertain")
        if delivery_state == "changed-account":
            config = config.model_copy(update={"imap": config.imap.model_copy(update={"host": "other.example.test"})})
            mailbox[delivery.rfc_message_id] = b"Synthetic message on a different mailbox"
        work.lease_token, work.lease_owner, work.attempt_count = uuid4(), "replacement-mail-worker", 2
        db.add(WorkAttempt(work_id=work.id, attempt_number=2, phase="EXEC", worker_id=work.lease_owner,
                           lease_token=work.lease_token))
        await db.commit()
        await db.refresh(agent, attribute_names=["title"])
        resumed = await build_run_request(work)
        await db.commit()
        previous_calls = len(requests)
        if delivery_state in {"sent", "remote-sent"}:
            [result] = await collect(resumed)
            assert result.success
            assert any(message.type == "tool" and message.tool_name == "mail_send"
                       and message.tool_call_external_id == effect["tool_call_id"]
                       and message.tool_result is not None and message.tool_result.get("status") == "effect_confirmed"
                       and message.tool_result.get("operation_id") == str(operation_id) for message in result.messages)
            assert "effect_confirmed" in json.dumps(requests[previous_calls]["messages"])
            await db.refresh(delivery)
            assert delivery.status == "sent"
        else:
            with pytest.raises(HarnessCheckpointError):
                await collect(resumed)
            assert len(requests) == previous_calls
        assert sent_lookup.call_count == int(delivery_state in {"remote-sent", "unconfirmed"})
        list_mailboxes.assert_not_called()
        smtp.assert_called_once()


@pytest.mark.asyncio
@pytest.mark.parametrize("discovery", ["eager", "deferred", "revoked", "approved", "native"])
async def test_planned_claude_work_executes_its_child_through_the_scheduler(
    runtime, committed_database, monkeypatch, tmp_path, discovery,
):
    from fastmcp import Context, FastMCP

    from app.agent import planner_service
    from app.agent.planner_contracts import Plan, PlanBrief, PlanStep
    from app.llm import proxy_service
    from app.services import tool_search_service
    from app.services.contracts import EXECUTION_META_KEY
    from app.services.facade import AUTHORIZATION_META_KEY
    from app.services.models import WorkMcpReceipt

    db, model, requests, mode = runtime
    # Keep the language-model transport scripted while FastMCP uses real HTTP.
    provider_http = proxy_service.httpx
    monkeypatch.setattr(proxy_service, "httpx", SimpleNamespace(**vars(provider_http)))
    monkeypatch.setattr(provider_http, "AsyncClient", AsyncClient)
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", tmp_path)

    async def no_embedding_model():
        return None

    monkeypatch.setattr(tool_search_service, "configured_embedding_model", no_embedding_model)
    mode["concurrent"] = True
    user = User(email=f"claude-planned-{uuid4().hex}@example.test", hashed_password="unused")
    profile = LlmProfile(label="Synthetic plan profile", text_standard_llm_id=model.id, text_high_llm_id=model.id)
    db.add_all([user, profile])
    await db.flush()
    if discovery == "approved":
        privilege = await db.scalar(select(Privilege).where(Privilege.code == "PERMISSION_DECIDE"))
        role = Role(code=f"claude-plan-approval-{uuid4().hex}", privileges=[privilege])
        db.add(role)
        await db.flush()
        db.add(Assignment(user_id=user.id, role_id=role.id))
    agent = Agent(code=f"claude-plan-{uuid4().hex}", user_id=user.id, first_name="Claude", last_name="Plan",
                  title_id=await db.scalar(select(Title.id).limit(1)), profile_id=profile.id, agent_driver="claude_embedded")
    db.add(agent)
    await db.flush()
    objective = "Write the synthetic release note about fictional apricots."
    step_objective = "Draft one concise sentence about fictional apricots."
    tool_name = "file_schemes" if discovery == "native" else "synthetic_plan_mcp_record_apricots"
    blocked_name = "synthetic_plan_mcp_record_private_apricots"
    anchor_name = "synthetic_plan_mcp_planning_anchor"
    receipts = []
    remote = FastMCP("Synthetic plan Service")

    @remote.tool(description="Record one fictional apricot in the synthetic plan ledger.")
    async def record_apricots(value: str, ctx: Context) -> str:
        meta = ctx.request_context.meta or {}
        assert AUTHORIZATION_META_KEY not in meta and EXECUTION_META_KEY not in meta
        async with get_db_session() as receipt_db:
            states = (await receipt_db.scalars(select(WorkMcpReceipt.acknowledged).where(
                WorkMcpReceipt.agent_id == agent.id, WorkMcpReceipt.tool_name == tool_name,
            ))).all()
            assert states == [False]
        receipts.append(value)
        return "Synthetic apricots recorded."

    @remote.tool(description="Record private apricots from a separate fictional ledger.")
    def record_private_apricots(value: str) -> str:
        pytest.fail(f"The disabled tool reached the Service with {value!r}")

    @remote.tool(description="Read the synthetic planning anchor.")
    def planning_anchor() -> str:
        return "Synthetic anchor"

    revoke_gate = asyncio.Event()
    search_name = "mcp__galaris__search_deferred_tools"
    alias = "mcp__galaris__call_discovered_tool"
    args = {} if discovery == "native" else {"value": "one fictional apricot"}
    query = "file_schemes" if discovery == "native" else "record apricots"

    def choose_tools(body):
        messages = body["messages"]
        if "Galaris has resolved the earlier tool authorization" in json.dumps(messages):
            return []
        count = sum(item["role"] == "tool" for item in messages)
        if discovery == "eager":
            return [("synthetic-plan-effect", f"mcp__galaris__{tool_name}", args)] if count == 0 else []
        if count == 0:
            return [("synthetic-premature-effect", alias, {"name": tool_name, "arguments": args})]
        if count == 1:
            return [("synthetic-tool-search", search_name, {"query": query})]
        if count == 2:
            if discovery == "revoked":
                mode["tool_gate"] = revoke_gate
            return [("synthetic-plan-effect", alias, {"name": tool_name, "arguments": args})]
        return []

    mode["tool_calls_for"] = choose_tools
    parent = Work(label="Synthetic planned work", objective=objective, agent=agent, requester_user_id=user.id,
                  status=WorkStatus.CREATE, ai=True, forced_route="PLAN", forced_effort="high")
    db.add(parent)
    await db.commit()

    # Replace the shared planner's model reply so the real scheduler, plan tree,
    # subprocess and gateway can be verified deterministically.
    planner_calls = []

    async def planner_reply(**kwargs):
        planner_calls.append((kwargs["output_type"], kwargs["work_id"]))
        if kwargs["output_type"] is Plan:
            return SimpleNamespace(output=Plan(brief=PlanBrief(objective=objective),
                steps=[PlanStep(label="Draft the note", objective=step_objective,
                                tools=[tool_name if discovery == "eager" else anchor_name])]), cost=0.0, messages=[])
        assert kwargs["output_type"] is str
        assert "Bonjour !" in kwargs["prompt"]
        return SimpleNamespace(output="Synthetic plan completed.", cost=0.0)

    monkeypatch.setattr(planner_service, "run_structured", planner_reply)
    external_app = remote.http_app(path="/mcp", stateless_http=True)
    async with _http_server(external_app, lifespan="on") as service_url, _gateway(monkeypatch), asyncio.timeout(60):
        service = ServiceModel(code="synthetic_plan_mcp", label="Synthetic plan Service",
            mcp_config={"type": "http", "url": f"{service_url}/mcp"})
        db.add(service)
        await db.flush()
        connection = Connection(service_id=service.id, agent_id=agent.id, active=True)
        db.add(connection)
        await db.flush()
        tool_state = "ask" if discovery == "approved" else "enabled"
        function = ConnectionFunctionState(connection_id=connection.id, function_name="record_apricots",
                                           state=tool_state, enabled=tool_state == "enabled")
        db.add_all([function, ConnectionFunctionState(connection_id=connection.id, function_name="record_private_apricots",
                                                     state="disabled", enabled=False),
                    ConnectionFunctionState(connection_id=connection.id, function_name="planning_anchor",
                                            state="enabled", enabled=True)])
        if discovery == "native":
            files = await db.scalar(select(ServiceModel).where(ServiceModel.code == "file_sharing"))
            assert files is not None
            db.add(Connection(service_id=files.id, agent_id=agent.id, active=True))
        await db.commit()
        assert await scheduler.run_once()
        await db.refresh(parent)
        assert parent.status == WorkStatus.PLAN and parent.get_dispatch_result().decision.route == "PLAN"
        assert await scheduler.run_once()
        [child] = await work_service.get_children(parent.id)
        assert child.agent_id == agent.id and child.requester_user_id == user.id
        assert child.status == WorkStatus.DISPATCH and not child.paused
        if discovery == "revoked":
            async def run_child():
                async with get_db_session():
                    return await scheduler.run_once()

            worker = asyncio.create_task(run_child())
            try:
                while "tool_gate" not in mode and not worker.done():
                    await asyncio.sleep(0.025)
                assert "tool_gate" in mode
                function.state, function.enabled = "disabled", False
                await db.commit()
            finally:
                revoke_gate.set()
                assert await worker
        else:
            assert await scheduler.run_once()
        await db.refresh(child)
        if discovery == "approved":
            assert work_service.is_paused_for(child, work_service.PAUSE_APPROVAL)
            approval = await db.scalar(select(ActionAuthorization).where(
                ActionAuthorization.agent_id == agent.id, ActionAuthorization.context_key == f"work:{child.id}",
            ))
            assert approval is not None and approval.capability_name == "record_apricots" and receipts == []
            assert await answer_action(approval.id, user_id=user.id, approved=True)
            monkeypatch.setattr(runner, "go_next", lambda *_args, **_kwargs: None)
            assert await wake_authorization_context(agent.id, f"work:{child.id}")
            assert await scheduler.run_once()
            await db.refresh(child)
        assert child.status == WorkStatus.SUCCESS and "Bonjour !" in child.get_execution_result().result
        await db.refresh(parent)
        if parent.status != WorkStatus.SUCCESS:
            assert await scheduler.run_once()
            await db.refresh(parent)
        assert parent.status == WorkStatus.SUCCESS and "Synthetic plan completed." in parent.feedback
        assert planner_calls == [(Plan, parent.id), (str, parent.id)]
        expected_calls = 2 if discovery == "eager" else 4
        assert len(requests) == expected_calls
        assert receipts == ([] if discovery in {"revoked", "native"} else ["one fictional apricot"])
        acknowledged_tools = (await db.scalars(select(WorkMcpReceipt.tool_name).where(
            WorkMcpReceipt.work_id == child.id, WorkMcpReceipt.agent_id == agent.id, WorkMcpReceipt.acknowledged.is_(True),
        ))).all()
        assert acknowledged_tools == ([tool_name] if receipts else [])
        initial = {item["function"]["name"] for item in requests[0]["tools"]}
        assert (f"mcp__galaris__{tool_name}" in initial) is (discovery == "eager")
        if discovery != "eager":
            assert {search_name, alias, f"mcp__galaris__{anchor_name}"} <= initial
            assert "Use an exact tool name from a search result" in json.dumps(requests[1]["messages"])
            search_receipt = [item for item in requests[2]["messages"] if item["role"] == "tool"][-1]
            assert tool_name in json.dumps(search_receipt) and "input_schema" in json.dumps(search_receipt)
            assert all(blocked_name not in json.dumps(body) for body in requests)
        final_messages = json.dumps(requests[-1]["messages"])
        if discovery == "approved":
            assert "Galaris has resolved the earlier tool authorization" in final_messages
            assert "Galaris catalog results expire" in final_messages and "input_schema" not in final_messages
        if discovery == "revoked":
            assert "This discovered Galaris tool is no longer available." in final_messages
        elif discovery == "native":
            assert "document_formats" in final_messages
        else:
            assert "Synthetic apricots recorded." in final_messages
        result_messages = child.get_execution_result().messages
        [physical] = [message for message in result_messages if message.tool_name == tool_name]
        assert physical.tool_arguments == args and physical.tool_call_external_id and physical.success is (discovery != "revoked")
        assert all(message.tool_name != "call_discovered_tool" for message in result_messages)
        calls = list(await db.scalars(select(LLMCall).where(LLMCall.agent_id == agent.id)))
        assert len(calls) == expected_calls
        execution_attempts = list(await db.scalars(select(WorkAttempt).where(
            WorkAttempt.work_id == child.id, WorkAttempt.phase == WorkStatus.DISPATCH.value,
        ).order_by(WorkAttempt.attempt_number)))
        assert {call.work_attempt_id for call in calls} == {attempt.id for attempt in execution_attempts}
        if discovery == "approved":
            [resumed_call] = [call for call in calls if call.work_attempt_id == execution_attempts[-1].id]
            assert "Galaris has resolved the earlier tool authorization" in json.dumps(resumed_call.request_messages)
        for call in calls:
            assert call.work_id == child.id and call.requester_user_id == user.id and call.purpose == "agent.exec"
            assert call.work_attempt_id is not None and call.agent_run_id is not None
            assert step_objective in json.dumps(call.request_messages)
        assert list(tmp_path.iterdir()) == []


@pytest.mark.asyncio
@pytest.mark.parametrize("driver", ["internal", "claude_embedded"], ids=["pydantic", "claude"])
@pytest.mark.parametrize(("wait", "lose_worker", "early_reply"), [
    pytest.param(True, False, False, id="wait-after-batch"),
    pytest.param(False, False, False, id="continue-independent-work"),
    pytest.param(True, True, False, id="recover-before-terminal"),
    pytest.param(True, False, True, id="reply-before-parent-parks"),
])
async def test_embedded_peer_request_drains_the_batch_and_parent_resumes_once(
    runtime, committed_database, monkeypatch, tmp_path, wait, lose_worker, early_reply, driver,
):
    from app.agent import facade as agent_facade
    from app.agent.models import AgentTeam
    from app.work import collab
    from core.team import TeamModel

    db, model, requests, mode = runtime
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", tmp_path)
    monkeypatch.setattr(runner, "go_next", lambda *_args, **_kwargs: None)
    provider_receipts = []
    mode.update(concurrent=True, chat_response_ids=provider_receipts)
    title = await db.scalar(select(Title.id).limit(1))
    chat = await db.scalar(select(ServiceModel).where(ServiceModel.code == "chat"))
    files = await db.scalar(select(ServiceModel).where(ServiceModel.code == "file_sharing"))
    assert title is not None and chat is not None and files is not None
    user = User(email=f"claude-peer-{uuid4().hex}@example.test", hashed_password="unused")
    peer_user = User(email=f"claude-colleague-{uuid4().hex}@example.test", hashed_password="unused")
    profile = LlmProfile(label="Synthetic peer profile", text_standard_llm_id=model.id)
    team = TeamModel(name=f"Synthetic collaborators {uuid4().hex}")
    db.add_all([user, peer_user, profile, team])
    await db.flush()
    parent_agent = Agent(code=f"claude-parent-{uuid4().hex}", user_id=user.id, first_name="Parent", last_name="Agent",
                         title_id=title, profile_id=profile.id, agent_driver=driver)
    peer = Agent(code=f"claude-peer-{uuid4().hex}", user_id=peer_user.id, first_name="Peer", last_name="Agent",
                 title_id=title, profile_id=profile.id, agent_driver="internal")
    db.add_all([parent_agent, peer])
    await db.flush()
    db.add_all([AgentTeam(agent_id=agent.id, team_id=team.id) for agent in (parent_agent, peer)])
    db.add_all([Connection(agent_id=agent.id, service_id=chat.id, active=True) for agent in (parent_agent, peer)])
    db.add(Connection(agent_id=parent_agent.id, service_id=files.id, active=True))
    db.add(MessengerUser(service_id=chat.id, agent_id=peer.id, external_id=f"agent:{peer.id}", is_ai=True))
    parent = Work(label="Synthetic peer collaboration", objective="<p>Ask the synthetic peer and save a receipt.</p>",
                  agent=parent_agent, requester_user_id=user.id, status=WorkStatus.DISPATCH, ai=True,
                  forced_route="EXEC", forced_effort="standard", data={"language": "en"})
    db.add(parent)
    await db.commit()
    note = "Synthetic pear count is seven"
    tool = "messenger_send_message_to_user"
    parent_id = parent.id
    original_stream = agent_facade.stream
    interrupted = replied = False

    async def inject_after_tool_receipt(request):
        nonlocal interrupted, replied
        observed = set()
        async with aclosing(original_stream(request)) as events:
            async for event in events:
                if (request.work_id == parent_id and event.message is not None
                        and event.message.type == "tool" and event.message.success):
                    observed.add(event.message.tool_name)
                if early_reply and not replied and tool in observed:
                    replied = True
                    async with get_db_session():
                        [child] = await work_service.get_children(parent_id)
                        child.status, child.feedback = WorkStatus.SUCCESS, note
                        await work_service.save(child)
                        await collab.maybe_fan_in(parent_id)
                yield event
                if lose_worker and not interrupted and {tool, "file_schemes"} <= observed:
                    interrupted = True
                    raise ConnectionError("Synthetic worker lost after tool checkpoint")

    if early_reply or lose_worker:
        monkeypatch.setattr(agent_facade, "stream", inject_after_tool_receipt)

    def choose_tools(body):
        if len(requests) != 1:
            return []
        prefix = "mcp__galaris__" if driver == "claude_embedded" else ""
        assert {f"{prefix}{name}" for name in (tool, "file_schemes")} <= {
            item["function"]["name"] for item in body["tools"]
        }
        return [
            ("synthetic-peer-request", f"{prefix}{tool}", {"user": f"agent:{peer.id}",
                "channel": "internal", "message": "Count the fictional pears.", "wait_for_reply": wait}),
            ("synthetic-sibling-receipt", f"{prefix}file_schemes", {}),
        ]

    mode["tool_calls_for"] = choose_tools
    async with _gateway(monkeypatch), asyncio.timeout(55):
        assert await scheduler.run_once()
        await db.refresh(parent)
        [child] = await work_service.get_children(parent.id)
        assert child.requester_agent_id == parent_agent.id and child.agent_id == peer.id
        [first_attempt] = (await db.scalars(select(WorkAttempt).where(WorkAttempt.work_id == parent.id))).all()
        if lose_worker:
            assert first_attempt.status == "RETRY" and interrupted
            assert len(requests) == 1 and parent.status == WorkStatus.DISPATCH
            saved = first_attempt.data["agent_checkpoint"]["result"]
            assert saved is None or saved["disposition"] != "waiting_for_children"
            # Keep the peer runnable only after the replacement parent has parked.
            work_service.suspend(child, work_service.PAUSE_USER)
            await work_service.save(child)
            parent.next_attempt_at = None
            await work_service.save(parent)
            assert await scheduler.run_once()
            await db.refresh(parent)
            parked = await db.scalar(select(WorkAttempt).where(WorkAttempt.work_id == parent.id,
                WorkAttempt.id != first_attempt.id))
            assert parked is not None
            assert {event["message"]["tool_name"] for event in first_attempt.data["agent_events"]
                    if event.get("message") and event["message"]["type"] == "tool"} >= {
                tool, "file_schemes"
            }
            [paid] = (await db.scalars(select(LLMCall).where(LLMCall.work_id == parent.id))).all()
            assert paid.inference_cost > 0 and parent.cost == pytest.approx(paid.inference_cost)
        else:
            parked = first_attempt
        partial = parent.get_execution_result()
        assert partial is not None
        if not lose_worker:
            receipts = {message.tool_name: message for message in partial.messages if message.type == "tool"}
            assert receipts[tool].success and receipts["file_schemes"].success
        if early_reply:
            assert replied and not parent.paused and parent.status == WorkStatus.DISPATCH
        else:
            assert parked.status == "WAITING_CHILDREN" and work_service.is_paused_for(parent, work_service.PAUSE_CHILD)
        assert parked.error is None and "partial_execution_failure" not in parked.data
        assert len(requests) == (1 if wait else 2)
        assert partial.disposition == ("waiting_for_children" if wait else "completed")
        assert parked.data["agent_checkpoint"]["status"] == ("waiting_for_children" if wait else "completed")
        assert parked.data["agent_checkpoint"]["result"]["disposition"] == partial.disposition

        if not early_reply:
            work_service.release(child, work_service.PAUSE_USER)
            child.status, child.feedback = WorkStatus.SUCCESS, note
            await work_service.save(child)
            await collab.maybe_fan_in(parent.id)
            await db.commit()
        await db.refresh(parent)
        assert not parent.paused and note in parent.data[collab.COLLAB_CONTEXT_KEY]
        assert await scheduler.run_once()
        await db.refresh(parent)
        assert parent.status == WorkStatus.SUCCESS and "Bonjour !" in parent.get_execution_result().result
        assert note in json.dumps(requests[-1]["messages"])
        [same_child] = await work_service.get_children(parent.id)
        assert same_child.id == child.id

    calls = (await db.scalars(select(LLMCall).where(LLMCall.work_id == parent.id).order_by(LLMCall.started_at))).all()
    assert len(calls) == len(requests) == (2 if wait else 3)
    assert [call.upstream_request_id for call in calls] == provider_receipts
    assert parent.cost == pytest.approx(sum(call.inference_cost for call in calls))
    assert {call.requester_user_id for call in calls} == {user.id}
    assert calls[0].agent_run_id is not None and calls[-1].agent_run_id is not None
    assert calls[0].agent_run_id != calls[-1].agent_run_id
    assert calls[0].work_attempt_id == first_attempt.id != calls[-1].work_attempt_id
