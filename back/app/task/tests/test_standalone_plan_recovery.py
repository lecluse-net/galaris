"""Replay a native blocked-plan decision without repeating its provider call."""

import asyncio
import json

import pytest
from aiohttp import web
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.llm.models import LLMCall, LLMProviderPermit
from app.services.authorization_models import ActionAuthorization
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_standalone_deepseek_chat import chat_data, configure_deepseek
from app.task.tests.test_standalone_plan import ledger, outline, scheduler, settled, set_leaf_limit, submit
from app.task.tests.test_standalone_task_worker import configure_agent, event

FLAG = "GALARIS_QUALIFY_STANDALONE_PLAN_RECOVERY"
OBJECTIVE = (
    "Propose a seed-exchange activity and a separate tree activity. "
    "If the seed exchange is not feasible, suggest a bird activity that needs no seeds."
)
PREFIX = "Name the shared meeting point before suggesting any activities."
PREFIX_ANSWER = "The meeting point is the pavilion next to the park entrance."
BLOCKED_OBJECTIVE = "Propose a simple seed exchange for a few neighbors."
BLOCKED = "BLOCKED: No seeds are available."
ALTERNATIVE = "Suggest a small bird observation activity without seeds."
LATER = "Suggest one separate neighborhood tree walk."
ALTERNATIVE_ANSWER = "Organize a short bird observation from the park bench."
LATER_ANSWER = "Invite the neighbors to a short walk among the trees."
SUMMARY = "Organize a bird observation and a neighborhood tree walk."
PURPOSE = "agent.planning_recovery"


def deepseek_fragment(index: int, answer: str) -> tuple[dict[str, str], bytes]:
    wire = {"id": f"chatcmpl_synthetic_plan_recovery_{index}", "object": "chat.completion.chunk",
            "model": "deepseek-v4-pro"}
    return wire, chat_data({
        **wire, "choices": [{"index": 0, "delta": {"role": "assistant", "content": answer},
                             "finish_reason": None}], "usage": None,
    })


@pytest.mark.asyncio
@pytest.mark.parametrize(("provider_code", "blocked_slot", "has_suffix", "journey"), [
    pytest.param("openai-api", 0, True, "lost-recovery-ack", id="first-leaf-lost-recovery-ack"),
    pytest.param("openai-api", 0, True, "reject-repeat", id="first-leaf-reject-repeat"),
    pytest.param("openai-api", 1, True, "lost-recovery-ack", id="after-success-lost-recovery-ack"),
    pytest.param("openai-api", 1, True, "reject-repeat", id="after-success-reject-repeat"),
    pytest.param("openai-api", 0, False, "lost-recovery-ack", id="terminal-only-leaf"),
    pytest.param("openai-api", 1, False, "lost-recovery-ack", id="terminal-after-success"),
    pytest.param("openai-api", 1, False, "reject-repeat", id="terminal-reject-repeat"),
    pytest.param("openai-api", 1, False, "no-spare-slot", id="terminal-at-frozen-leaf-limit"),
    pytest.param("openai-api", 1, False, "legacy-flag", id="resume-without-old-flag"),
    pytest.param("openai-api", 0, False, "legacy-trace", id="old-unqualified-trace"),
    pytest.param("deepseek", 1, True, "lost-recovery-ack", id="deepseek-after-success-lost-recovery-ack"),
    pytest.param("deepseek", 0, False, "lost-recovery-ack", id="deepseek-terminal-only-leaf"),
    pytest.param("deepseek", 0, True, "reject-repeat", id="deepseek-first-leaf-reject-repeat"),
    pytest.param("deepseek", 0, True, "reject-effect", id="deepseek-reject-external-effect"),
    pytest.param("deepseek", 1, False, "no-spare-slot", id="deepseek-at-frozen-leaf-limit"),
    pytest.param("deepseek", 0, True, "old-false-trace", id="deepseek-old-false-trace"),
    pytest.param("deepseek", 1, True, "ambiguous", id="deepseek-ambiguous-recovery"),
    pytest.param("deepseek", 1, True, "force-stop", id="deepseek-stop-during-recovery"),
])
async def test_standalone_replans_once_without_replaying_work(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
    monkeypatch: pytest.MonkeyPatch, provider_code: str, blocked_slot: int, has_suffix: bool, journey: str,
) -> None:
    deepseek = provider_code == "deepseek"
    if deepseek:
        agent = await configure_deepseek(committed_database, unused_tcp_port, reasoning="none")
    else:
        agent = await configure_agent(committed_database, unused_tcp_port)
    monkeypatch.setenv("APP_ENV", "test")
    monkeypatch.delenv("GALARIS_QUALIFY_STANDALONE_COLLECTION_PLAN", raising=False)
    if journey == "legacy-flag":
        monkeypatch.setenv(FLAG, "1")
    else:
        monkeypatch.delenv(FLAG, raising=False)
    objectives = ((PREFIX,) if blocked_slot else ()) + (BLOCKED_OBJECTIVE,) + ((LATER,) if has_suffix else ())
    no_spare_slot = journey == "no-spare-slot"
    legacy_trace = journey in {"legacy-trace", "old-false-trace"}
    interrupted = journey == "force-stop"
    ambiguous = journey == "ambiguous"
    async with committed_database.begin() as db:
        await set_leaf_limit(db, len(objectives) + int(not no_spare_slot))
    reached, release, admitted, closed = asyncio.Event(), asyncio.Event(), asyncio.Event(), asyncio.Event()
    seen: list[str] = []
    refused = journey in {"reject-effect", "reject-repeat"}
    replacement = {
        "reject-repeat": BLOCKED_OBJECTIVE,
        "reject-effect": "Create a document and attach it.",
    }.get(journey, ALTERNATIVE)
    summary = SUMMARY if has_suffix else ALTERNATIVE_ANSWER

    async def responses(request: web.Request) -> web.StreamResponse:
        token = "synthetic-deepseek-key" if deepseek else "synthetic-standalone-key"
        assert request.headers.get("Authorization") == f"Bearer {token}"
        body = await request.json()
        assert body["stream"] is True and "tools" not in body
        if deepseek:
            assert body == {
                "model": "deepseek-v4-pro", "messages": body["messages"],
                "thinking": {"type": "disabled"}, "stream": True,
                "stream_options": {"include_usage": True},
            }
            assert [message["role"] for message in body["messages"]] == ["system", "user"]
        prompt = body["messages" if deepseek else "input"][-1]["content"]
        index = len(seen)
        seen.append(prompt)
        if index == 0:
            answer = outline(objectives)
        elif blocked_slot and index == 1:
            assert PREFIX in prompt
            answer = PREFIX_ANSWER
        elif index == blocked_slot + 1:
            assert BLOCKED_OBJECTIVE in prompt
            if no_spare_slot:
                # Raising the live limit must not change the already admitted graph's bound.
                async with committed_database.begin() as db:
                    await set_leaf_limit(db, len(objectives) + 1)
            if legacy_trace:
                # Reproduce an installed graph from a binary that did not opt the planner into recovery.
                await admitted.wait()
                async with committed_database.begin() as db:
                    persisted = await db.execute(text("""
                        UPDATE task_attempts SET data=jsonb_set(data,'{agent_run}', CASE
                            WHEN :explicit_false THEN jsonb_set(data->'agent_run',
                                '{standalone_plan_recovery_enabled}', 'false'::jsonb)
                            ELSE (data->'agent_run')-'standalone_plan_recovery_enabled' END)
                        WHERE task_id=:root AND data #>> '{agent_run,standalone_plan_stage}'='planner'
                            AND data ? 'native_plan_graph'
                        RETURNING id
                    """), {"root": root, "explicit_false": journey == "old-false-trace"})
                    assert persisted.scalar_one()
            answer = BLOCKED
        elif index == blocked_slot + 2:
            assert not no_spare_slot and not legacy_trace
            assert BLOCKED in prompt and (LATER in prompt) == has_suffix
            if blocked_slot:
                assert PREFIX_ANSWER in prompt
            answer = json.dumps({
                "outcome": "REPLAN", "rationale": "A bird observation does not require seeds.",
                "steps": [{"label": "Observation", "objective": replacement}],
            })
            if interrupted or ambiguous:
                # The candidate decision is parseable but has no stop, usage
                # or [DONE]. Neither a crash nor a stop can publish it.
                _, payload = deepseek_fragment(index, answer)
                response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
                await response.prepare(request)
                await response.write(payload)
                transport = request.transport
                assert transport is not None
                reached.set()
                while not release.is_set():
                    if transport.is_closing():
                        closed.set()
                        return response
                    try:
                        await asyncio.wait_for(release.wait(), .02)
                    except TimeoutError:
                        continue
                return response
            reached.set()
            await release.wait()
        elif index == blocked_slot + 3:
            assert not refused and not interrupted and not ambiguous and ALTERNATIVE in prompt
            answer = ALTERNATIVE_ANSWER
        elif has_suffix and index == blocked_slot + 4:
            assert LATER in prompt
            answer = LATER_ANSWER
        else:
            assert index == blocked_slot + 4 + int(has_suffix) and ALTERNATIVE_ANSWER in prompt
            assert (LATER_ANSWER in prompt) == has_suffix
            assert BLOCKED not in prompt
            if blocked_slot:
                assert PREFIX_ANSWER in prompt
            answer = summary
        if deepseek:
            wire, payload = deepseek_fragment(index, answer)
            payload += chat_data({
                **wire, "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 8, "completion_tokens": 4, "total_tokens": 12,
                          "prompt_cache_hit_tokens": 3, "prompt_cache_miss_tokens": 5},
            })
            return web.Response(body=payload + b"data: [DONE]\n\n", content_type="text/event-stream")
        return web.Response(body=event({"type": "response.output_text.delta", "output_index": 0, "delta": answer}) + event({
            "type": "response.completed",
            "response": {"id": f"resp_synthetic_plan_recovery_{index}", "status": "completed", "output": [],
                         "usage": {"input_tokens": 8, "output_tokens": 4, "total_tokens": 12}},
        }), content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/v1/chat/completions" if deepseek else "/v1/responses", responses)
    runner = web.AppRunner(server)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with scheduler() as (worker, http):
            requested = OBJECTIVE if has_suffix else (
                "Propose a seed-exchange activity, or a bird activity if seeds are unavailable."
            )
            root = await submit(http, agent, f"{PREFIX} {requested}" if blocked_slot else requested)
            admitted.set()
            if no_spare_slot or legacy_trace:
                result = await settled(committed_database, root, TaskStatus.ERROR)
                assert result.plan and len(result.plan["steps"]) == len(objectives)
                assert result.data and "blocked_recovery" not in result.data
                async with committed_database() as db:
                    calls = (await db.scalars(select(LLMCall).where(LLMCall.agent_id == agent.agent))).all()
                    assert len(seen) == len(calls) == blocked_slot + 2
                    assert all(call.purpose != PURPOSE and call.status == "completed" for call in calls)
                    assert result.cost == pytest.approx(sum(call.cost for call in calls))
                return
            try:
                await asyncio.wait_for(reached.wait(), 10)
            except TimeoutError:
                async with committed_database() as db:
                    pending = await db.get(Task, root)
                    assert pending
                    raise AssertionError(f"Native PLAN did not ask for a recovery decision at slot {blocked_slot}. "
                                         f"Root {pending.status}, provider requests {len(seen)}, "
                                         f"error {pending.last_error}.") from None
            async with committed_database() as db:
                pending = await db.get(Task, root)
                assert pending and pending.plan and pending.data
                assert pending.plan["cursor"] == blocked_slot and len(pending.plan["steps"]) == len(objectives)
                assert pending.data["blocked_recovery"]["status"] == "planning"
                scope = pending.data["execution_scope"]
                rows = (await db.scalars(select(Task).where(Task.parent_id == root)
                         .order_by(Task.data["plan_step"].as_integer()))).all()
                prefix, blocked = rows[:blocked_slot], rows[blocked_slot]
                later = rows[-1] if has_suffix else None
                prefix_before = [(row.id, row.revision, row.cost, row.execution_result) for row in prefix]
                prefix_calls = [await ledger(committed_database, row.id, True, "agent.exec") for row in prefix]
                if blocked_slot:
                    assert prefix[0].execution_result and prefix[0].execution_result["result"] == PREFIX_ANSWER
                assert blocked.execution_result and blocked.execution_result["result"] == BLOCKED
                if later:
                    assert later.paused and later.attempt_count == 0
                blocked_id, later_id = blocked.id, later.id if later else None
                revision = pending.revision
            if interrupted:
                saved = await ledger(committed_database, root, False, PURPOSE)
                response = await http.post(f"/api/tasks/{root}/force-terminate", headers=agent.headers,
                                           json={"expected_revision": revision})
                assert response.status_code == 200 and response.json()["status"] == "ERROR", response.text
                await asyncio.wait_for(closed.wait(), 4)
                assert not release.is_set()
                async with asyncio.timeout(4):
                    while True:
                        async with committed_database() as db:
                            stopped = await db.get(LLMCall, saved.id)
                            if stopped and stopped.status != "running":
                                assert stopped.status == "cancelled" and stopped.finish_reason == "task_plan_lease_ended"
                                break
                        await asyncio.sleep(.02)
            else:
                if ambiguous:
                    saved = await ledger(committed_database, root, False, PURPOSE)
                    worker.kill()
                    await worker.wait()
                    await asyncio.wait_for(closed.wait(), 4)
                else:
                    async with committed_database.begin() as db:
                        # Commit only the provider receipt, then lose the publication ACK.
                        await db.execute(text("SELECT id FROM tasks WHERE id=:id FOR NO KEY UPDATE"), {"id": root})
                        release.set()
                        saved = await ledger(committed_database, root, True, PURPOSE)
                        worker.kill()
                        await worker.wait()
                async with committed_database.begin() as db:
                    pending = await db.get(Task, root)
                    assert pending and pending.lease_token and pending.execution_result is None
                    await db.execute(text("UPDATE tasks SET lease_expires_at=clock_timestamp()-interval '1 second'"
                                          " WHERE id=:id"), {"id": root})
        monkeypatch.delenv(FLAG, raising=False)
        async with scheduler() as (_worker, http):
            terminal = TaskStatus.ERROR if refused or ambiguous or interrupted else TaskStatus.SUCCESS
            result = await settled(committed_database, root, terminal)
            detail = await http.get(f"/api/tasks/{root}", headers=agent.headers)
            assert detail.status_code == 200 and detail.json()["status"] == terminal.value
            async with committed_database() as db:
                rows = (await db.scalars(select(Task).where(Task.parent_id == root)
                         .order_by(Task.data["plan_step"].as_integer()))).all()
                journal = (await db.scalars(select(LLMCall).where(LLMCall.agent_id == agent.agent)
                            .order_by(LLMCall.started_at))).all()
                (recovery,) = [call for call in journal if call.purpose == PURPOSE]
                assert (recovery.id, recovery.task_attempt_id, recovery.response_text) == (
                    saved.id, saved.task_attempt_id, saved.response_text,
                )
                assert recovery.id == recovery.agent_run_id and recovery.llm_id == agent.model
                assert recovery.task_id == root and recovery.requester_user_id == agent.owner
                assert recovery.task_attempt_id is not None
                assert await db.get(LLMProviderPermit, recovery.id) is None
                attempt = await db.get(TaskAttempt, recovery.task_attempt_id)
                assert attempt and attempt.finished_at and not attempt.retryable
                assert len(seen) == len(journal) == blocked_slot + (
                    3 if terminal == TaskStatus.ERROR else 5 + int(has_suffix)
                )
                assert all(call.status == "completed" for call in journal if call.id != recovery.id)
                assert recovery.status == ("cancelled" if interrupted else "error" if ambiguous else "completed")
                if interrupted or ambiguous:
                    assert not recovery.response_text and recovery.upstream_request_id is None and recovery.cost == 0
                    assert result.lease_token is None and result.next_attempt_at is None
                if not interrupted:
                    assert result.cost == pytest.approx(sum(call.cost for call in journal))
                if deepseek:
                    for index, call in enumerate(journal):
                        assert call.provider_code == provider_code and call.llm_id == agent.model
                        if call.status == "completed":
                            assert call.upstream_request_id == f"chatcmpl_synthetic_plan_recovery_{index}"
                            assert (call.input_tokens, call.output_tokens, call.cache_read_tokens, call.total_tokens) == (8, 4, 3, 12)
                            assert call.cost == pytest.approx((5 * 2 + 3 + 4 * 4) / 1_000_000)
                assert result.data and result.data["execution_scope"] == scope
                assert all(row.data and row.data["execution_scope"] == scope for row in rows)
                assert await db.scalar(select(ActionAuthorization.id).where(ActionAuthorization.agent_id == agent.agent)) is None
                assert [(row.id, row.revision, row.cost, row.execution_result) for row in rows[:blocked_slot]] == prefix_before
                assert [(call.id, call.task_attempt_id, call.response_text) for call in journal if call.task_id in {
                    row[0] for row in prefix_before
                }] == [(call.id, call.task_attempt_id, call.response_text) for call in prefix_calls]
                assert rows[blocked_slot].id == blocked_id
                if has_suffix:
                    assert rows[-1].id == later_id
                assert rows[blocked_slot].execution_result and rows[blocked_slot].execution_result["result"] == BLOCKED
                if terminal == TaskStatus.ERROR:
                    assert len(rows) == len(objectives)
                    if has_suffix:
                        assert rows[-1].attempt_count == 0
                else:
                    assert len(rows) == len(objectives) + 1
                    blocked = rows[blocked_slot]
                    alternative = rows[blocked_slot + 1]
                    assert blocked.data and blocked.data["plan_blocked_recovered"]
                    assert alternative.execution_result and alternative.execution_result["result"] == ALTERNATIVE_ANSWER
                    if has_suffix:
                        assert rows[-1].execution_result and rows[-1].execution_result["result"] == LATER_ANSWER
                    assert result.execution_result and result.execution_result["result"] == summary
                    assert result.plan and result.plan["cursor"] == len(objectives) + 1
    finally:
        release.set()
        await runner.cleanup()
