"""Exercise a human decision and its deferred Chat Task effect on native HTTP."""

import asyncio
import json
from contextlib import AsyncExitStack
from uuid import UUID, uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import select, text

from app.chat.tests.test_native_facade import _scope
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.conversation.models import ConversationRound, ConversationRoundMessage, ConversationTaskLink
from app.llm import LLM, LLMProvider, LlmProfile
from app.llm.models import LLMCall
from app.messenger import create_internal_room
from app.services.models import Service
from app.services.authorization_models import ActionAuthorization
from app.task import Task
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.http.tests.test_native_http import _standalone as _review_without_worker
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.conftest import responses_sse  # noqa: F401

from .standalone_site import configure_empty_normal_chat
from .test_standalone_round import _standalone


async def _login(client: httpx.AsyncClient, email: str, password: str) -> dict[str, str]:
    # These are independent browser sessions. Signing in again with an
    # existing refresh cookie revokes that browser's previous family.
    async with httpx.AsyncClient(base_url=client.base_url, timeout=client.timeout, trust_env=False) as browser:
        auth = await browser.post("/api/auth/login-json", json={"email": email, "password": password})
    assert auth.status_code == 200, auth.text
    return {"Authorization": f"Bearer {auth.json()['access_token']}"}


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", [
    "approved", "denied", "revoked_after_decision", "revoked_before_decision", "cancelled", "expired",
    "approved_model", "revoked_after_decision_model",
    "approved_model_pre_ask", "role_revoked_model_pre_ask", "tool_revoked_model_pre_ask",
])
async def test_standalone_chat_task_creation_requires_the_human_decision(
    committed_database, monkeypatch, unused_tcp_port_factory, responses_sse, outcome: str,
) -> None:
    pre_ask_crash = outcome.endswith("_pre_ask")
    outcome = outcome.removesuffix("_pre_ask")
    modeled = outcome.endswith("_model")
    outcome = outcome.removesuffix("_model")
    revoked_pre_ask = pre_ask_crash and outcome in {"role_revoked", "tool_revoked"}
    approved = outcome in {"approved", "revoked_after_decision"}
    revoked_before = outcome == "revoked_before_decision"
    revoked_after = outcome == "revoked_after_decision"
    skipped = revoked_before or revoked_after or outcome in {"cancelled", "expired"}
    created = outcome == "approved"
    terminal = "ERROR_RESOLVED" if skipped else "SUCCEEDED"
    provider_port = unused_tcp_port_factory()
    password = "Synthetic standalone explicit task 81"
    source = "Inventory the synthetic lighthouse."
    prompt = "Could you queue a background inventory of our synthetic lighthouse exhibits?" if modeled else f"Create a task: {source}"
    arguments = {"label": source, "objective": f"<p>{source}</p>"}
    model_name = "gpt-4o-mini"
    async with get_db_session() as db:
        agent, owner, outsider = await _scope(db)
        await configure_empty_normal_chat(db, agent.id)
        codes = ("CHAT_ACCESS", "CHAT_SEND", "PERMISSION_ACCESS", "PERMISSION_DECIDE", "PERMISSION_REVOKE")
        grants = (await db.scalars(select(Privilege).where(Privilege.code.in_(codes)))).all()
        assert {grant.code for grant in grants} == set(codes)
        suffix = uuid4().hex[:8]
        role = Role(code=f"synthetic-task-decider-{suffix}", privileges=list(grants))
        reviewer = Role(code=f"synthetic-task-observer-{suffix}",
                        privileges=[grant for grant in grants if grant.code not in {
                            "PERMISSION_DECIDE", "PERMISSION_REVOKE",
                        }])
        db.add_all([role, reviewer])
        for user in (owner, outsider):
            user.email = user.email.replace("@example.test", "@example.com")
            user.hashed_password = encrypt_password(password)
        await db.flush()
        db.add_all([
            Assignment(user_id=owner.id, role_id=role.id, is_default=True),
            Assignment(user_id=owner.id, role_id=reviewer.id),
            Assignment(user_id=outsider.id, role_id=role.id, is_default=True),
        ])
        await db.execute(text("UPDATE public.llm_profiles SET is_default_fallback=false WHERE is_default_fallback"))
        provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
        if provider is None:
            provider = LLMProvider(name="Synthetic Task model host", catalog_code="openai-api")
            db.add(provider)
        provider.base_url = f"http://127.0.0.1:{provider_port}/v1"
        provider.api_key = get_encryption_service().encrypt("synthetic-task-creation-key")
        provider.is_active = True
        await db.flush()
        model = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == model_name))
        if model is None:
            model = LLM(provider=provider, llm_name=model_name, code=f"synthetic-task-creation-{uuid4().hex}",
                        label="Synthetic Task model", cost_per_input_token=1, cost_per_output_token=2)
            db.add(model)
            await db.flush()
        profile = LlmProfile(label="Synthetic Task creation", text_low_llm_id=model.id, text_standard_llm_id=model.id)
        db.add(profile)
        service = await db.scalar(select(Service).where(Service.code == "task"))
        assert service is not None
        service.conversation_tools = {"native": ["task_run"]}
        account = await db.scalar(select(Connection).where(Connection.agent_id == agent.id,
                                                            Connection.service_id == service.id, Connection.active.is_(True)))
        assert account is not None
        await db.flush()
        await set_connection_function_state(account.id, "task_run", "ask", commit=False)
        agent.profile_id = profile.id
        agent.agent_driver = "internal"
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id)
        assert room is not None
        room_id, agent_id, owner_id, account_id = room.id, agent.id, owner.id, account.id
        owner_email, outsider_email = owner.email, outsider.email
        decider_role, reviewer_role = role.id, reviewer.id
        decision_grant = next(grant.id for grant in grants if grant.code == "PERMISSION_DECIDE")
        database = await db.scalar(text("SELECT current_database()"))
        await db.commit()
    assert database is not None
    # The binary path is absolute. An absent PATH rules out a Python process.
    monkeypatch.setenv("PATH", "/nonexistent")
    calls: list[tuple[str, str, dict]] = []

    async def provider_request(request: web.Request) -> web.Response:
        body = await request.json()
        calls.append((request.method, request.path, body))
        assert modeled and len(calls) == 1
        assert (request.method, request.path) == ("POST", "/v1/responses")
        assert body["model"] == model_name and body["stream"] is True and body["store"] is False
        assert body["input"][-1]["content"] == prompt and body["parallel_tool_calls"] is False
        [tool] = body["tools"]
        assert tool["type"] == "function" and tool["name"] == "task_run"
        assert tool["parameters"]["additionalProperties"] is False
        assert set(tool["parameters"]["required"]) == set(arguments) == set(tool["parameters"]["properties"])
        result = {"type": "function_call", "id": "fc_synthetic_task", "call_id": "call_synthetic_task",
                  "name": "task_run", "arguments": json.dumps(arguments), "status": "completed"}
        return web.Response(content_type="text/event-stream", text=responses_sse({
            "id": "resp_synthetic_task", "object": "response", "status": "completed", "model": model_name,
            "output": [result], "usage": {"input_tokens": 9, "output_tokens": 6, "total_tokens": 15, "cost": 0.000021},
        }))

    messages = f"/api/chat/rooms/{room_id}/messages"
    activity = f"/api/chat/rooms/{room_id}/activity"
    review = "/api/services/action-authorizations"
    payload = {"client_message_id": str(uuid4()), "text": prompt}
    retained_call: UUID | None = None

    async def assert_provider_receipt(db, round_id: UUID) -> LLMCall | None:
        rows = (await db.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id))).all()
        if not modeled:
            assert not rows and not calls
            return None
        [row] = rows
        assert len(calls) == 1 and row.status == "completed" and row.upstream_request_id == "resp_synthetic_task"
        if retained_call is not None:
            assert row.id == retained_call
        assert row.requester_user_id == owner_id and row.agent_id == agent_id
        assert (row.input_tokens, row.output_tokens) == (9, 6)
        [request] = row.tool_calls
        assert request["id"] == "call_synthetic_task" and request["name"] == "task_run"
        assert request["arguments"] == arguments
        return row

    async def wait_pending(round_id: UUID) -> UUID:
        async with asyncio.timeout(10):
            while True:
                async with get_db_session() as db:
                    authorization_id = await db.scalar(select(ActionAuthorization.id).where(
                        ActionAuthorization.context_key == f"round:{round_id}", ActionAuthorization.status == "pending",
                    ))
                    if authorization_id is not None:
                        return authorization_id
                    observed = await db.get(ConversationRound, round_id)
                    assert observed is not None and observed.status in {"FROZEN", "CLAIMED", "RUNNING", "WAITING_APPROVAL"}, (
                        observed.status if observed else None, observed.last_error if observed else None,
                    )
                assert modeled, "A literal Task must stage its Ask at intake"
                await asyncio.sleep(.05)

    async def check_before_ask(db, round_id: UUID, status: str) -> UUID:
        round_ = await db.get(ConversationRound, round_id, populate_existing=True)
        assert round_ is not None and round_.status == status and not round_.effect_started
        assert round_.encrypted_checkpoint is None
        assert await db.scalar(select(ActionAuthorization.id).where(ActionAuthorization.agent_id == agent_id)) is None
        assert await db.scalar(select(Task.id).where(Task.agent_id == agent_id)) is None
        assert await db.scalar(select(ConversationTaskLink.id).where(ConversationTaskLink.round_id == round_id)) is None
        call = await assert_provider_receipt(db, round_id)
        assert call is not None
        return call.id

    async def check_unexecuted(round_id: UUID, authorization_id: UUID, status: str) -> None:
        async with get_db_session() as db:
            row = await db.get(ActionAuthorization, authorization_id)
            round_ = await db.get(ConversationRound, round_id)
            assert row is not None and row.status == status
            assert row.agent_id == agent_id and row.approver_user_id == owner_id
            assert row.connection_id == account_id and row.context_key == f"round:{round_id}"
            assert (row.source, row.capability_kind, row.capability_name, row.policy_name, row.mode) == (
                "mcp", "tool", "task_run", "standalone-chat-task-approval/v1", "ask",
            )
            assert row.encrypted_receipt is None and row.claimed_at is None
            assert round_ is not None and not round_.effect_started
            assert await db.scalar(select(Task.id).where(Task.agent_id == agent_id)) is None
            assert await db.scalar(select(ConversationTaskLink.id).where(
                ConversationTaskLink.round_id == round_id,
            )) is None
            await assert_provider_receipt(db, round_id)
            assert round_.status == "WAITING_APPROVAL"
            if status in {"pending", "invalidated", "expired"}:
                assert row.decided_at is None
            else:
                assert row.decided_at is not None and row.decision_source == "human"

    async def check_terminal(round_id: UUID, authorization_id: UUID, input_id: UUID) -> UUID | None:
        async with get_db_session() as db:
            [saved] = (await db.scalars(select(ConversationRound).where(ConversationRound.room_id == room_id))).all()
            assert saved.id == round_id and saved.status == terminal
            assert saved.delivery_state == ("SKIPPED" if skipped else "DELIVERED")
            assert saved.effect_started is created
            assert saved.encrypted_checkpoint is None
            [authorization] = (await db.scalars(select(ActionAuthorization).where(
                ActionAuthorization.agent_id == agent_id,
            ))).all()
            assert authorization.id == authorization_id
            if revoked_before or outcome in {"cancelled", "expired"}:
                assert authorization.decision_source != "human" and authorization.decided_at is None
            else:
                assert authorization.decision_source == "human"
            assert authorization.policy_name == "standalone-chat-task-approval/v1"
            assert authorization.encrypted_arguments is None
            call = await assert_provider_receipt(db, round_id)
            if not skipped:
                result = saved.execution_result
                assert result is not None
                if call is None:
                    assert result["cost"] == 0
                else:
                    assert call.cost > 0 and result["cost"] == call.cost
                    assert result["usage"] == {
                        "requests": 1, "cost": call.cost,
                        "input_tokens": call.input_tokens, "output_tokens": call.output_tokens,
                        "cache_read_tokens": call.cache_read_tokens, "cache_write_tokens": call.cache_write_tokens,
                        "reasoning_tokens": call.reasoning_tokens, "token_quality": "exact", "cost_quality": "exact",
                    }
            links = (await db.scalars(select(ConversationTaskLink).where(ConversationTaskLink.round_id == round_id))).all()
            tasks = (await db.scalars(select(Task).where(Task.agent_id == agent_id))).all()
            if not created:
                assert authorization.status == (
                    "expired" if outcome == "expired" else "invalidated" if skipped else "denied"
                )
                assert authorization.cancelled_by_user_id == (owner_id if outcome == "cancelled" else None)
                assert authorization.encrypted_receipt is None and authorization.claimed_at is None
                assert not tasks and not links
                return None

            [task], [link] = tasks, links
            assert authorization.status == "completed" and authorization.encrypted_receipt is not None
            receipt = json.loads(get_encryption_service().decrypt(authorization.encrypted_receipt))
            assert receipt == {"task_id": str(task.id), "round": str(round_id), "input": str(input_id),
                               "operation": authorization.operation_key}
            assert link.task_id == task.id and link.action_key == f"task-create:{authorization.operation_key}"
            assert task.requester_user_id == owner_id and task.parent_id is None
            assert (task.label, task.objective, task.objective_media_type) == (source, f"<p>{source}</p>", "text/html")
            assert task.data["messenger_message_id"] == str(input_id)
            return task.id

    server = web.Application()
    server.router.add_route("*", "/{path:.*}", provider_request)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", provider_port).start()
        async with AsyncExitStack() as initial:
            barrier = await initial.enter_async_context(get_db_session()) if pre_ask_crash else None
            if barrier is not None:
                # Permit the real admission and LLM ledger writes, but block
                # the Ask INSERT. The only isolated DB writer waiting on this
                # relation is this test's Task proposal. Release after SIGKILL.
                await barrier.execute(text("LOCK TABLE public.service_action_authorizations IN SHARE MODE"))
            native = await initial.enter_async_context(_standalone(unused_tcp_port_factory(), database, crash=pre_ask_crash))
            outsider_headers = await _login(native, outsider_email, password)
            forbidden = await native.post(messages, headers=outsider_headers, json=payload)
            assert forbidden.status_code == 403, forbidden.text
            headers = await _login(native, owner_email, password)
            response = await native.post(messages, headers=headers, json=payload)
            assert response.status_code == 201, response.text
            input_id = UUID(response.json()["id"])
            async with get_db_session() as db:
                [round_] = (await db.scalars(select(ConversationRound).join(ConversationRoundMessage).where(
                    ConversationRound.room_id == room_id, ConversationRoundMessage.role == "input",
                    ConversationRoundMessage.message_id == input_id,
                ))).all()
                round_id = round_.id
            if barrier is not None:
                async with asyncio.timeout(10):
                    while not await barrier.scalar(text(
                        "SELECT EXISTS(SELECT FROM pg_locks WHERE locktype='relation' "
                        "AND database=(SELECT oid FROM pg_database WHERE datname=current_database()) "
                        "AND relation='public.service_action_authorizations'::regclass "
                        "AND mode='RowExclusiveLock' AND NOT granted)"
                    )):
                        await asyncio.sleep(.05)
                retained_call = await check_before_ask(barrier, round_id, "RUNNING")
            else:
                authorization_id = await wait_pending(round_id)
                await check_unexecuted(round_id, authorization_id, "pending")

        if pre_ask_crash:
            async with get_db_session() as db:
                await db.execute(text("SET LOCAL lock_timeout = '4s'"))
                expired = await db.scalar(text(
                    "UPDATE public.conversation_rounds SET lease_expires_at=clock_timestamp()-interval '1 second' "
                    "WHERE id=:round AND status='RUNNING' AND lease_owner='standalone-chat/v1' RETURNING id"
                ), {"round": round_id})
                assert expired == round_id
                assert await check_before_ask(db, round_id, "RUNNING") == retained_call
                if outcome == "role_revoked":
                    removed = await db.scalar(text(
                        "DELETE FROM public.role_privileges WHERE role_id=:role AND privilege_id=:grant "
                        "RETURNING privilege_id"
                    ), {"role": decider_role, "grant": decision_grant})
                    assert removed == decision_grant
                elif outcome == "tool_revoked":
                    disabled = await db.scalar(text(
                        "UPDATE public.connection_function_state SET enabled=false,state='disabled' "
                        "WHERE connection_id=:account AND capability_kind='tool' AND function_name='task_run' "
                        "AND state='ask' RETURNING connection_id"
                    ), {"account": account_id})
                    assert disabled == account_id
                await db.commit()
            async with _standalone(unused_tcp_port_factory(), database) as native:
                if not revoked_pre_ask:
                    authorization_id = await wait_pending(round_id)
                    await check_unexecuted(round_id, authorization_id, "pending")
                    async with get_db_session() as db:
                        resumed = await db.get(ConversationRound, round_id)
                        assert resumed is not None and resumed.attempt_count == 2
                else:
                    async with asyncio.timeout(12):
                        while True:
                            async with get_db_session() as db:
                                observed = await db.get(ConversationRound, round_id)
                                if observed is not None and observed.status == "ERROR_RESOLVED":
                                    assert observed.delivery_state == "SKIPPED" and observed.attempt_count == 1
                                    assert await check_before_ask(db, round_id, "ERROR_RESOLVED") == retained_call
                                    break
                            await asyncio.sleep(.05)
                    headers = await _login(native, owner_email, password)
                    replayed = await native.post(messages, headers=headers, json=payload)
                    assert replayed.status_code == 201 and replayed.json()["id"] == str(input_id), replayed.text
                    journal = await native.get(messages, headers=headers)
                    assert journal.status_code == 200 and [row["id"] for row in journal.json()["items"]] == [str(input_id)]
            if revoked_pre_ask:
                return

        # A listener without Conversation workers must durably record the
        # human decision but cannot create or link a Task on this HTTP request.
        item_url = f"{review}/{authorization_id}"
        answer_url = f"{item_url}/answer"
        async with _review_without_worker(database) as native:
            headers = await _login(native, owner_email, password)
            outsider_headers = await _login(native, outsider_email, password)
            pending = await native.get(review, headers=headers, params={"agent_id": agent_id, "status": "pending"})
            assert pending.status_code == 200, pending.text
            [item] = pending.json()["items"]
            assert item["id"] == str(authorization_id) and item["status"] == "pending"
            assert item["capability_name"] == "task_run"
            detail = await native.get(item_url, headers=headers)
            assert detail.status_code == 200 and detail.json()["can_answer"] is True, detail.text
            assert (await native.get(item_url, headers=outsider_headers)).status_code == 404
            assert (await native.post(answer_url, headers=outsider_headers, json={"approved": True})).status_code == 404

            switched = await native.post("/api/authorize/switch-role", headers=headers, json={"role_id": reviewer_role})
            assert switched.status_code == 200, switched.text
            read_only = {"Authorization": f"Bearer {switched.json()['access_token']}"}
            detail = await native.get(item_url, headers=read_only)
            assert detail.status_code == 200 and detail.json()["can_answer"] is False, detail.text
            assert (await native.post(answer_url, headers=read_only, json={"approved": True})).status_code == 403
            await check_unexecuted(round_id, authorization_id, "pending")

            if outcome == "cancelled":
                cancel_url = f"{item_url}/cancel"
                assert (await native.post(cancel_url, headers=outsider_headers)).status_code == 404
                assert (await native.post(cancel_url, headers=read_only)).status_code == 403
                cancelled = await native.post(cancel_url, headers=headers)
                assert cancelled.status_code == 200 and cancelled.json() == {"cancelled": True}, cancelled.text
                await check_unexecuted(round_id, authorization_id, "invalidated")
            elif outcome == "expired":
                async with get_db_session() as db:
                    changed = await db.scalar(text(
                        "UPDATE public.service_action_authorizations SET expires_at=clock_timestamp()-interval '1 second' "
                        "WHERE id=:ask AND status='pending' RETURNING id"
                    ), {"ask": authorization_id})
                    assert changed == authorization_id
                    await db.commit()
                decision = await native.post(answer_url, headers=headers, json={"approved": True})
                assert decision.status_code == 409, decision.text
                await check_unexecuted(round_id, authorization_id, "expired")
            elif revoked_before:
                # Leave the Ask untouched. Remove only the original role's
                # decision privilege so the restarted worker must notice.
                async with get_db_session() as db:
                    removed = await db.scalar(text(
                        "DELETE FROM public.role_privileges WHERE role_id=:role AND privilege_id=:grant "
                        "RETURNING privilege_id"
                    ), {"role": decider_role, "grant": decision_grant})
                    assert removed == decision_grant
                    await db.commit()
                await check_unexecuted(round_id, authorization_id, "pending")
            else:
                decision = await native.post(answer_url, headers=headers, json={"approved": approved})
                assert decision.status_code == 200 and decision.json() == {"accepted": True}, decision.text
                await check_unexecuted(round_id, authorization_id, "approved" if approved else "denied")
            if revoked_after:
                # Change the exact connection's current function policy while
                # the durable human approval still exists and no worker runs.
                # The worker must recheck it before any effect or output.
                async with get_db_session() as db:
                    disabled = await db.scalar(text(
                        "UPDATE public.connection_function_state SET enabled=false,state='disabled' "
                        "WHERE connection_id=:account AND capability_kind='tool' AND function_name='task_run' "
                        "AND state='ask' RETURNING connection_id"
                    ), {"account": account_id})
                    assert disabled == account_id
                    await db.commit()
                await check_unexecuted(round_id, authorization_id, "approved")

        async with _standalone(unused_tcp_port_factory(), database) as native:
            headers = await _login(native, owner_email, password)
            async with asyncio.timeout(15):
                while True:
                    projection = await native.get(activity, headers=headers)
                    assert projection.status_code == 200, projection.text
                    [item] = projection.json()["items"]
                    assert item["id"] == str(round_id)
                    if item["status"] == terminal:
                        assert (item["response_message_id"] is None) is skipped
                        break
                    assert item["status"] in {"WAITING_APPROVAL", "FROZEN", "CLAIMED", "RUNNING"}, projection.text
                    await asyncio.sleep(.05)
            task_id = await check_terminal(round_id, authorization_id, input_id)

            # A browser can reconnect and resend either acknowledgement.
            # No decision can reopen a closed request or use a removed grant.
            for retry in (approved, not approved):
                replay = await native.post(answer_url, headers=headers, json={"approved": retry})
                assert replay.status_code == (403 if revoked_before else 409), replay.text
            resent = await native.post(messages, headers=headers, json=payload)
            assert resent.status_code == 201 and resent.json()["id"] == str(input_id), resent.text
            journal = await native.get(messages, headers=headers)
            assert journal.status_code == 200, journal.text
            entry, *replies = journal.json()["items"]
            assert entry["id"] == str(input_id) and entry["text"] == prompt
            if skipped:
                assert not replies
            else:
                [reply] = replies
                assert reply["id"] == item["response_message_id"] and reply["direction"] == "outbound"
                if task_id is not None:
                    assert f"galaris://task/{task_id}" in reply["text"]
                else:
                    assert "galaris://task/" not in reply["text"]
            assert await check_terminal(round_id, authorization_id, input_id) == task_id
    finally:
        await runner.cleanup()
