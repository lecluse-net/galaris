"""A fresh configured-internal Task can use the native loop without changing its agent."""

import asyncio
import builtins
from datetime import datetime, timedelta, timezone
import json
from unittest.mock import AsyncMock
from uuid import UUID, uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent import executor_service, facade
from app.agent.contracts import (
    LEGACY_LOCAL_READ_TASK_ADMISSION, LEGACY_TASK_CATALOGUE_TRACE_KEY, LEGACY_TASK_FALLBACK_TRACE_KEY,
    LEGACY_TASK_SKILL_TRACE_KEY, LEGACY_TEXT_TASK_ADMISSION, StaleAgentRunError,
)
from app.agent.execution_errors import HarnessExecutionError
from app.agent.models import Agent, Title
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.harness import rust_driver, rust_task_effects, rust_task_loop
from app.harness.skills import LEGACY_GALARIS_READ, read_skill_resource, skill_guide_instructions
from app.llm import LlmProfile
from app.llm.models import LLMCall, LLMInference
from app.llm.provider_models import LLM, LLMProvider
from app.services import (
    list_available_connection_functions, list_enabled_native_mcp_definitions, sync_integrated_service_connections,
)
from app.services.facade import task_tool_catalog_is_empty
from app.services.models import TaskMcpReceipt
from app.skill import skill_service, storage
from app.task import native_run_storage, scheduler, task_service
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.schemas import TaskCreate
from core.user import UserModel
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


responses_sse = inference_fixtures.responses_sse
chat_completions_sse = inference_fixtures.chat_completions_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", [
    "complete", "recover", "legacy_tools", "existing_legacy_run", "unknown_read",
    "read_recover", "read_revoked", "read_missing_receipt",
    "profile_primary", "profile_recover", "profile_drift", "profile_http_refusal", "profile_partial_stream",
    "automatic", "automatic_recover",
    "automatic_skill_local_reads", "automatic_skill_local_reads_service_revoked",
    "automatic_skill_local_reads_skill_revoked", "automatic_skill_unknown_read",
    "groq_complete", "groq_recover", "groq_drift", "groq_backup",
    "deepseek_complete", "deepseek_recover", "deepseek_drift", "deepseek_partial",
    "gemini_complete", "gemini_recover", "gemini_read_recover", "gemini_read_revoked",
    "mistral_complete", "mistral_recover", "mistral_partial",
    "anthropic_complete", "anthropic_recover", "anthropic_partial",
    "mistral_openai_recover", "anthropic_openai_recover", "anthropic_openai_partial",
])
async def test_fresh_text_task_freezes_native_execution_without_remapping_legacy_runs(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, scenario,
):
    db = inference_db
    automatic = scenario.startswith("automatic")
    combined = scenario.startswith("automatic_skill_local_reads")
    unqualified_skill = scenario == "automatic_skill_unknown_read"
    reads = scenario.startswith(("read_", "gemini_read_")) or combined
    retained_reads = (
        {"task_get", "document_revision_list"} if reads
        else {"file_info", "task_get"} if scenario == "unknown_read" or unqualified_skill else set()
    )
    direct_backup = "_openai_" in scenario
    profiled = scenario.startswith("profile_") or scenario == "groq_backup" or direct_backup
    standby_used = scenario in {"profile_recover", "profile_drift", "mistral_openai_recover", "anthropic_openai_recover"}
    submitted_failure = scenario in {
        "profile_http_refusal", "profile_partial_stream", "deepseek_partial", "mistral_partial",
        "anthropic_partial", "anthropic_openai_partial",
    }
    groq = scenario.startswith("groq_")
    deepseek = scenario.startswith("deepseek_")
    gemini = scenario.startswith("gemini_")
    mistral = scenario.startswith("mistral_")
    anthropic = scenario.startswith("anthropic_")
    deepseek_thinking = scenario in {"deepseek_recover", "deepseek_drift"}
    recovery = reads or scenario in {
        "recover", "automatic_recover", "groq_recover", "groq_drift",
        "deepseek_recover", "deepseek_drift", "gemini_recover", "mistral_recover", "anthropic_recover",
    } or standby_used
    import_module = builtins.__import__
    sdk_imports = []

    def require_no_sdk(name, *args, **kwargs):
        if name == "pydantic_ai" or name.startswith("pydantic_ai."):
            sdk_imports.append(name)
            raise ImportError("The qualified Task entry must not import Pydantic AI.")
        return import_module(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", require_no_sdk)
    catalog_code = (
        "gemini" if gemini else "deepseek" if deepseek else "groq" if groq
        else "mistral" if mistral else "anthropic-api" if anthropic else "openai-api"
    )
    base_path = "/v1beta/openai" if gemini else "/openai/v1" if groq else "/v1"
    model_name = {
        "gemini": "gemini-2.5-flash", "deepseek": "deepseek-v4-pro", "groq": "openai/gpt-oss-20b",
        "mistral": "mistral-small-latest", "anthropic-api": "claude-sonnet-4-6",
    }.get(catalog_code, "gpt-5.4")
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == catalog_code))
    if provider is None:
        provider = LLMProvider(name="Synthetic Responses provider", catalog_code=catalog_code)
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}{base_path}"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = not standby_used
    llm = LLM(
        provider=provider, code=f"cutover-model-{uuid4().hex}",
        llm_name=model_name, label="Synthetic text model",
        cost_per_input_token=1, cost_per_output_token=2,
    )
    owner = UserModel(email=f"cutover-{uuid4().hex}@example.test", hashed_password="unused")
    db.add_all([owner, llm])
    await db.flush()
    effort = (
        "high" if deepseek_thinking else None if mistral else "none" if deepseek or anthropic else "low"
    )
    profile = LlmProfile(label="Synthetic executor profile", text_standard_llm_id=llm.id,
                         text_standard_reasoning_effort=effort)
    if automatic:
        profile.text_low_llm_id = llm.id
    db.add(profile)
    if profiled:
        standby_catalog = "openai-api" if direct_backup else "gemini"
        standby_provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == standby_catalog))
        if standby_provider is None:
            standby_provider = LLMProvider(name="Synthetic Task standby", catalog_code=standby_catalog)
            db.add(standby_provider)
        standby_provider.base_url = provider.base_url
        standby_provider.api_key = get_encryption_service().encrypt("synthetic-standby-key")
        standby_provider.is_active = True
        standby = LLM(provider=standby_provider, code=f"cutover-backup-{uuid4().hex}",
                      llm_name="gpt-5.4" if direct_backup else "gemini-2.5-flash", label="Synthetic text standby")
        db.add(standby)
        await db.flush()
        backup_profile = LlmProfile(label="Synthetic executor standby", text_standard_llm_id=standby.id,
                                    text_standard_reasoning_effort="low")
        db.add(backup_profile)
        await db.flush()
        backup_id, standby_id = backup_profile.id, standby.id
    await db.flush()
    agent = Agent(
        code=f"cutover-agent-{uuid4().hex}", first_name="Synthetic", last_name="Agent",
        title=Title(label="Synthetic", gender="F"), user_id=owner.id, agent_driver="internal",
        profile_id=profile.id, fallback_profile_id=backup_id if profiled else None,
    )
    db.add(agent)
    await db.flush()
    agent_id, owner_id, model_id = agent.id, owner.id, llm.id
    skill = await skill_service.get_by_code("galaris")
    assert skill is not None
    if combined or unqualified_skill:
        assert not rust_driver.settings.is_dev
        assert storage.runtime_loading("galaris") == "deferred"
        assert await skill_service.get_assigned_codes(agent_id) == ["galaris"]
    else:
        await skill_service.set_agent_authorization(skill.id, agent_id, "disabled")
    await sync_integrated_service_connections(agent_id)
    disabled = []
    retained = {}
    if scenario != "legacy_tools":
        # New agents have mandatory connections. Disable their functions through
        # the same editable policy used by real operators, without removing Services.
        connection_ids = list(await db.scalars(select(Connection.id).where(
            Connection.agent_id == agent_id, Connection.active.is_(True),
        )))
        for connection_id in connection_ids:
            inventory = await list_available_connection_functions(connection_id)
            for entry in inventory["functions"]:
                if entry["source"] == "native" and entry["effective"]:
                    name = entry["name"]
                    if name in retained_reads:
                        retained[name] = connection_id
                    else:
                        await set_connection_function_state(connection_id, name, "disabled", commit=False)
                        disabled.append((connection_id, name))
        assert retained.keys() == retained_reads
    observed_label = "Closed synthetic lighthouse inventory"
    if reads:
        observed_task = Task(
            label=observed_label, objective="Synthetic immutable observation.", status=TaskStatus.SUCCESS,
            agent_id=agent_id, requester_user_id=owner_id,
        )
        db.add(observed_task)
        await db.flush()
        observed_uri = f"galaris://task/{observed_task.id}"
    else:
        observed_uri = None
    await db.commit()
    task = await task_service.create(TaskCreate(
        label="Synthetic direct text Task", objective=(
            f"Consult the Galaris Long-term memory guide and read the authorized closed record {observed_uri}."
            if combined else f"Read the closed lighthouse record {observed_uri} then write one sentence."
            if reads else "Write one sentence about an imaginary lighthouse."
        ),
        agent_id=agent_id, forced_route=None if automatic else "EXEC",
        forced_effort=None if automatic else "standard",
    ), requester_user_id=owner_id)
    task_id = task.id
    answer = "<p>The glass lighthouse glows violet every evening.</p>"
    calls = []
    section = "Long-term memory"
    guide = (
        skill_guide_instructions("galaris", storage.read_text("galaris", "SKILL.md"), LEGACY_GALARIS_READ)
        if combined else ""
    )
    chapter = read_skill_resource("galaris", section=section) if combined else ""
    if combined:
        local_invocation = AsyncMock(wraps=rust_task_effects._call_tool)
        skill_invocation = AsyncMock(wraps=rust_task_loop.settle_skill)
        monkeypatch.setattr(rust_task_effects, "_call_tool", local_invocation)
        monkeypatch.setattr(rust_task_loop, "settle_skill", skill_invocation)

    async def responses(incoming):
        body = await incoming.json()
        index = len(calls)
        calls.append(body)
        standby_responses = direct_backup and standby_used
        assert incoming.headers.get("Authorization") == (
            "Bearer synthetic-standby-key" if standby_responses else "Bearer synthetic-key"
        )
        assert body["stream"] is True and body["model"] == (standby.llm_name if standby_responses else llm.llm_name)
        if automatic and index == 0:
            [output_tool] = body["tools"]
            assert output_tool["name"] == "final_result"
            return web.Response(text=responses_sse({
                "id": "automatic-route", "object": "response", "created_at": 1, "status": "completed",
                "model": body["model"], "output": [{
                    "id": "dispatch-decision", "type": "function_call", "status": "completed",
                    "call_id": "dispatch-output", "name": output_tool["name"],
                    "arguments": '{"route":"EXEC","effort":"standard","language":"en","organization":"direct"}',
                }], "usage": {"input_tokens": 6, "output_tokens": 2, "total_tokens": 8},
            }, empty_terminal=True), content_type="text/event-stream")
        if groq:
            assert "store" not in body and "previous_response_id" not in body and "include" not in body
        else:
            assert body["store"] is False
        if combined:
            assert [tool["name"] for tool in body["tools"]] == ["load_capability", *sorted(retained_reads)]
            assert body["tools"][0]["strict"] is True
            assert all(tool["strict"] is False for tool in body["tools"][1:])
            assert "capability:deferred_capabilities" in body["instructions"]
            if index > 1:
                # The Service tool schemas must stay visible and byte-stable,
                # while the original Skill reader is revealed only in history.
                assert body["tools"] == calls[1]["tools"]
                assert body["instructions"] == calls[1]["instructions"]
        else:
            assert {tool["name"] for tool in body.get("tools", [])} == retained_reads
        assert body["reasoning"]["effort"] == "low"
        assert task.objective in str(body["input"])
        if scenario == "profile_http_refusal":
            return web.json_response({"error": {"message": "Synthetic upstream refusal."}}, status=503)
        if combined:
            receipts = [item for item in body["input"] if item.get("type") == "function_call_output"]
            additions = [item for item in body["input"] if item.get("type") == "additional_tools"]
            if index == 1:
                assert not receipts and not additions
            else:
                [revealed] = additions
                assert [item["name"] for item in revealed["tools"]] == [LEGACY_GALARIS_READ]
                assert receipts[0]["call_id"] == "load-galaris"
                assert json.loads(receipts[0]["output"]) == {"instructions": guide}
            if index >= 3:
                assert receipts[1]["call_id"] == "read-galaris" and receipts[1]["output"] == chapter
            if index < 4:
                name, call_id, arguments = (
                    ("load_capability", "load-galaris", {"id": "galaris"}),
                    (LEGACY_GALARIS_READ, "read-galaris", {"section": section}),
                    ("task_get", "read-closed-task", {"task_id": observed_uri}),
                )[index - 1]
                message = {
                    "id": f"tool-{index}", "type": "function_call", "status": "completed", "call_id": call_id,
                    "name": name, "arguments": json.dumps(arguments),
                }
            else:
                assert index == 4 and len(receipts) == 3
                assert receipts[2]["call_id"] == "read-closed-task" and observed_label in receipts[2]["output"]
                message = {"id": "answer", "type": "message", "role": "assistant", "status": "completed",
                           "content": [{"type": "output_text", "annotations": [], "text": answer}]}
        elif reads and index == 0:
            message = {"id": "lookup", "type": "function_call", "status": "completed", "call_id": "read-closed-task",
                       "name": "task_get", "arguments": '{"task_id":"' + str(observed_uri) + '"}'}
        else:
            if reads:
                [receipt] = [entry for entry in body["input"] if entry.get("type") == "function_call_output"]
                assert receipt["call_id"] == "read-closed-task" and observed_label in receipt["output"]
            message = {"id": "answer", "type": "message", "role": "assistant", "status": "completed",
                       "content": [{"type": "output_text", "annotations": [], "text": answer}]}
        wire = responses_sse({
            "id": f"cutover-response-{index}", "object": "response", "created_at": 1, "status": "completed",
            "model": body["model"], "output": [message],
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        }, empty_terminal=True)
        if scenario == "profile_partial_stream":
            # Deliver a real text delta but no terminal marker.
            wire = "\n\n".join(wire.split("\n\n")[:4]) + "\n\n"
        return web.Response(text=wire, content_type="text/event-stream")

    async def chat(incoming):
        body = await incoming.json()
        index = len(calls)
        calls.append(body)
        if deepseek or gemini or mistral or anthropic:
            assert incoming.headers.get("Authorization") == "Bearer synthetic-key"
            assert body["model"] == model_name and body["stream"] is True
            assert {tool["function"]["name"] for tool in body.get("tools", [])} == retained_reads
            assert "previous_response_id" not in body
            assert task.objective in str(body["messages"])
            if gemini:
                assert body["reasoning_effort"] == "low" and "thinking" not in body
            elif deepseek:
                assert body["thinking"] == {"type": "enabled" if deepseek_thinking else "disabled"}
                if deepseek_thinking:
                    assert body["reasoning_effort"] == "high"
            else:
                assert "thinking" not in body and "reasoning_effort" not in body
            if gemini and reads and index == 0:
                tool = ("task_get", "read-closed-task", json.dumps({"task_id": observed_uri}))
                return web.Response(text=chat_completions_sse(body["model"], tool=tool),
                                    content_type="text/event-stream")
            if gemini and reads:
                assert index == 1 and body["tools"] == calls[0]["tools"]
                [receipt] = [message for message in body["messages"] if message.get("role") == "tool"]
                assert receipt["tool_call_id"] == "read-closed-task" and observed_label in receipt["content"]
            reasoning = "Check the synthetic evidence privately." if deepseek_thinking else ""
            return web.Response(text=chat_completions_sse(body["model"], text=answer, reasoning=reasoning,
                                terminal=not submitted_failure), content_type="text/event-stream")
        assert standby_used and body["model"] == standby.llm_name and body["stream"] is True
        assert not body.get("tools") and body["reasoning_effort"] == "low"
        assert incoming.headers.get("Authorization") == "Bearer synthetic-standby-key"
        return web.Response(text=chat_completions_sse(body["model"], text=answer), content_type="text/event-stream")

    async def claim(phase):
        claimed = await scheduler._claim_specific(task_id, priority=0)
        assert claimed is not None and claimed[1] == phase
        return claimed

    server = web.Application()
    server.router.add_post(f"{base_path}/responses", responses)
    server.router.add_post(f"{base_path if gemini else '/v1'}/chat/completions", chat)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            dispatched = await claim(TaskStatus.CREATE)
            await scheduler._run_claimed_action(dispatched[0], dispatched[1], dispatched[-1])
            await db.refresh(task)
            assert task.status == TaskStatus.DISPATCH
            assert task.get_dispatch_result().driver_code == "internal"
            assert len(calls) == int(automatic)
            if automatic:
                assert task.forced_route is None and task.forced_effort is None
                assert task.get_dispatch_result().decision.route == "EXEC" and task.cost > 0
            claimed = await claim(TaskStatus.DISPATCH)
            await db.refresh(task)
            if scenario in {"legacy_tools", "existing_legacy_run", "unknown_read", "groq_backup"} or unqualified_skill:
                assert await task_tool_catalog_is_empty(agent_id, task_id) is (scenario in {"existing_legacy_run", "groq_backup"})
                if scenario == "unknown_read" or unqualified_skill:
                    live = await list_enabled_native_mcp_definitions(agent_id, task_id=task_id, runtime="internal")
                    assert {definition.name for definition in live} == retained_reads
                if scenario == "existing_legacy_run":
                    run_id = uuid4()
                    from app.agent.task_port import task_port

                    await task_port.activate_agent_run(task, {
                        "driver_code": "internal", "request_run_id": str(run_id),
                    })
                legacy = await facade.build_run_request(task)
                assert legacy.driver_code == "internal"
                if scenario == "existing_legacy_run":
                    assert legacy.run_id == run_id
                assert len(calls) == int(automatic) and not sdk_imports
                return
            expected_calls = 4 if combined else 2 if reads and scenario != "read_missing_receipt" else 1
            total_calls = expected_calls + int(automatic)
            if recovery:
                relay = rust_task_loop.relay_native_turn

                async def lose_acknowledgement(*args, **kwargs):
                    result = await relay(*args, **kwargs)
                    if not kwargs["replay"] and len(calls) == total_calls:
                        raise TimeoutError("Synthetic interruption after physical provider commit")
                    return result

                if scenario == "read_missing_receipt":
                    call_tool = rust_task_effects._call_tool

                    async def lose_read_result(*args, **kwargs):
                        await call_tool(*args, **kwargs)
                        raise TimeoutError("Synthetic interruption after Task read acknowledgement")

                    monkeypatch.setattr(rust_task_effects, "_call_tool", lose_read_result)
                else:
                    monkeypatch.setattr(rust_task_loop, "relay_native_turn", lose_acknowledgement)
                with pytest.raises(HarnessExecutionError, match="Synthetic interruption"):
                    await executor_service.run(task)
                assert len(calls) == total_calls
                await db.refresh(task)
                checkpoint = facade._read_run_checkpoint(task.data)
                assert checkpoint is not None and checkpoint.driver_code == rust_driver.RUST_HARNESS.code
                assert rust_driver.RustCheckpointPolicy().assess(checkpoint).state == "reconcile"
                assert native_run_storage.text_admission_cas_supported()
                frozen = dict(task.data[facade.RUN_IDENTITY_DATA_KEY])
                with pytest.raises(StaleAgentRunError):
                    await native_run_storage.activate(
                        task_id, task.lease_token, task.objective, {}, set(),
                        {"driver_code": "internal", "request_run_id": str(uuid4())},
                    )
                await db.refresh(task)
                assert task.data[facade.RUN_IDENTITY_DATA_KEY] == frozen
                task.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
                await db.commit()
                monkeypatch.setattr(scheduler, "_last_lease_recovery", 0.0)
                await scheduler._recover_expired_leases()
                await db.refresh(task)
                assert task.status == TaskStatus.DISPATCH
                # Changed live permissions cannot expand a checkpoint that froze
                # its original tool schemas. An enabled-to-ask change keeps the
                # read visible, but revokes permission to reuse a saved result.
                if scenario in {"read_revoked", "gemini_read_revoked", "automatic_skill_local_reads_service_revoked"}:
                    await set_connection_function_state(retained["task_get"], "task_get", "ask", commit=False)
                elif scenario == "automatic_skill_local_reads_skill_revoked":
                    await skill_service.set_agent_authorization(skill.id, agent_id, "disabled")
                elif scenario == "profile_drift":
                    backup_profile.text_standard_reasoning_effort = "medium"
                elif scenario in {"groq_drift", "deepseek_drift"}:
                    provider.base_url += "/changed-after-release"
                elif not combined:
                    enabled_name = "document_chart" if reads else "task_get"
                    for connection_id, name in disabled:
                        if name == enabled_name:
                            await set_connection_function_state(connection_id, name, "default", commit=False)
                    live = await list_enabled_native_mcp_definitions(agent_id, task_id=task_id, runtime="internal")
                    assert {definition.name for definition in live} == retained_reads | {enabled_name}
                if scenario not in {"profile_drift", "groq_drift", "deepseek_drift"}:
                    assert not await task_tool_catalog_is_empty(agent_id, task_id)
                async def no_fresh_context(*args, **kwargs):
                    raise AssertionError("Recovery must use the journaled prompt without recalling new context.")

                monkeypatch.setattr(facade, "_build_task_run_context", no_fresh_context)
                task.next_attempt_at = None
                await db.commit()
                claimed = await claim(TaskStatus.DISPATCH)
            await scheduler._run_claimed_action(claimed[0], claimed[1], claimed[-1])
    finally:
        await runner.cleanup()

    await db.refresh(task)
    await db.refresh(agent)
    assert agent.agent_driver == "internal"
    succeeds = not submitted_failure and not scenario.endswith("_revoked") and scenario not in {
        "read_missing_receipt", "profile_drift", "groq_drift", "deepseek_drift",
    }
    if submitted_failure:
        assert task.status != TaskStatus.SUCCESS and task.last_error
    else:
        assert task.status == (TaskStatus.SUCCESS if succeeds else TaskStatus.ERROR), task.last_error
        result = task.get_execution_result()
        assert result is not None and result.success is succeeds
        if succeeds:
            assert result.result == answer
        else:
            assert answer not in (result.result or "")
            assert observed_label not in (result.result or "")
            if scenario == "automatic_skill_local_reads_service_revoked":
                assert "authorized live read" in (task.last_error or "")
            if scenario == "automatic_skill_local_reads_skill_revoked":
                assert "Galaris Skill is no longer authorized" in (task.last_error or "")
    attempts = (await db.scalars(select(TaskAttempt).where(
        TaskAttempt.task_id == task_id, TaskAttempt.phase == TaskStatus.DISPATCH.value,
    ).order_by(TaskAttempt.attempt_number))).all()
    assert len(attempts) == (2 if recovery else 1)
    run_id = attempts[0].data["agent_run"]["request_run_id"]
    for attempt in attempts:
        admission = attempt.data["agent_run"]
        assert admission["task_admission"] == (LEGACY_LOCAL_READ_TASK_ADMISSION if reads else LEGACY_TEXT_TASK_ADMISSION)
        assert admission["driver_code"] == rust_driver.RUST_HARNESS.code
        assert admission["configured_driver_code"] == "internal"
        if automatic:
            route_attempt = await db.get(TaskAttempt, UUID(admission["legacy_dispatch_attempt"]))
            assert route_attempt is not None and route_attempt.task_id == task_id and route_attempt.phase == "CREATE"
            assert route_attempt.data["native_direct_dispatch"]
        assert admission["call_recovery"] is False
        if reads:
            assert admission["request_limit"] >= 2
            assert admission[LEGACY_TASK_CATALOGUE_TRACE_KEY]["names"] == sorted(retained_reads)
            assert admission[LEGACY_TASK_CATALOGUE_TRACE_KEY] == attempts[0].data["agent_run"][LEGACY_TASK_CATALOGUE_TRACE_KEY]
        else:
            assert admission["request_limit"] == 1
        assert admission["request_run_id"] == run_id
        assert admission["attempt_id"] == str(attempt.id) and admission["model_id"] == model_id
        if profiled:
            assert admission[LEGACY_TASK_FALLBACK_TRACE_KEY] == attempts[0].data["agent_run"][LEGACY_TASK_FALLBACK_TRACE_KEY]
            assert len(admission[LEGACY_TASK_FALLBACK_TRACE_KEY]) == 64
        else:
            assert LEGACY_TASK_FALLBACK_TRACE_KEY not in admission
        if combined:
            assert admission[LEGACY_TASK_SKILL_TRACE_KEY] == attempts[0].data["agent_run"][LEGACY_TASK_SKILL_TRACE_KEY]
            assert len(admission[LEGACY_TASK_SKILL_TRACE_KEY]) == 64
        if succeeds or attempt is attempts[0]:
            assert attempt.data["agent_checkpoint"]["runtime_run_id"] == run_id
    all_calls = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task_id))).all()
    if automatic:
        [dispatch] = [item for item in all_calls if item.purpose == "agent.dispatch"]
        assert dispatch.cost > 0
        if succeeds:
            assert task.cost == pytest.approx(sum(item.cost for item in all_calls))
    physical = [item for item in all_calls if item.purpose == "agent.exec"]
    assert len(physical) == expected_calls
    if (deepseek or gemini or mistral or anthropic) and not (direct_backup and standby_used):
        assert all(call.provider_code == catalog_code and call.effective_model == model_name for call in physical)
        if not submitted_failure:
            assert all(call.input_tokens == 12 and call.output_tokens == 3 for call in physical)
    assert all(str(item.agent_run_id) == run_id and item.task_attempt_id == attempts[0].id
               and item.purpose == "agent.exec" for item in physical)
    if profiled:
        [job] = (await db.scalars(select(LLMInference).where(LLMInference.request["task_id"].astext == str(task_id)))).all()
        [call] = physical
        if standby_used:
            assert call.llm_id == job.request["llm_id"] == standby_id
            assert call.fallback_profile_id == backup_id and call.fallback_from_llm_id == model_id
            assert call.fallback_reason == "primary_provider_inactive_before_submission"
        else:
            assert call.llm_id == job.request["llm_id"] == model_id and call.fallback_from_llm_id is None
    if reads:
        [original] = (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task_id))).all()
        assert original.tool_name == "task_get" and original.acknowledged and original.agent_id == agent_id
    if combined:
        assert all(item.status == "completed" and item.cost > 0 for item in physical)
        assert [item.args[2] for item in skill_invocation.await_args_list] == ["load_capability", LEGACY_GALARIS_READ]
        dispatched = [item for item in local_invocation.await_args_list if not item.kwargs.get("verify_read")]
        verified = [item for item in local_invocation.await_args_list if item.kwargs.get("verify_read")]
        assert len(dispatched) == 1
        if succeeds:
            [verified_read] = verified
            assert verified_read.args[2].operation_id == dispatched[0].args[2].operation_id == original.operation_uuid
        else:
            assert len(verified) <= 1
    assert len(calls) == total_calls and not sdk_imports
