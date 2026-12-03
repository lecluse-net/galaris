"""Run discovery, durable Data creation and both PLAN waves from a real Task POST."""

import asyncio
import json
from html import escape
from uuid import UUID, uuid4

import pytest
from aiohttp import web
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.connection import facade as connections
from app.connection.models import Connection
from app.document.models import Document, DocumentRevision
from app.llm.models import LLMCall
from app.services.authorization import fingerprint
from app.services.authorization_models import ActionAuthorization
from app.services.mandatory_services import sync_integrated_service_connections
from app.services.models import Service
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_standalone_deepseek_chat import chat_data, configure_deepseek
from app.task.tests.test_standalone_plan import ledger, scheduler, settled, submit
from app.task.tests.test_standalone_plan_collection import FLAG, ITEMS
from app.task.tests.test_standalone_task_worker import configure_agent, event
from core.authorize.models import Assignment, Privilege, Role, RolePrivilege
from core.database import get_db_session
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password
from core.util import get_encryption_service

DEMAND = "Summarize exactly these four announced activities in order. " + " ".join(
    f"{item['key']} — {item['label']}: {item['inputs']['detail']}." for item in ITEMS
)
OUTLINE = json.dumps({"collection": {"source": "inline_request", "label": "Announced activities",
    "inventory_objective": "List only the finite activities supplied in the original request.",
    "item_objective": "Summarize one supplied activity in one sentence."}})


async def document_for(db: AsyncSession, discovery: UUID) -> Document | None:
    return await db.scalar(select(Document).where(Document.creation_key.contains(str(discovery))))


async def tree(db: AsyncSession, root: UUID) -> tuple[Task, Task]:
    group = (await db.scalars(select(Task).where(Task.parent_id == root))).one()
    discovery = (await db.scalars(select(Task).where(Task.parent_id == group.id,
        Task.data["plan_step"].as_integer() == 0))).one()
    return group, discovery


@pytest.mark.asyncio
@pytest.mark.parametrize(("provider_code", "journey"), [
    pytest.param("openai-api", journey, id=journey) for journey in (
        "lost_ack", "failure_before_assoc", "revoked_before_assoc", "ask_once", "ask_denied", "ask_revoked", "invented_item",
        "ask_cancel_pending", "ask_cancel_approved", "discovery-opt-in-required", "ask_missing_item", "ask_reordered_items",
    )
] + [
    pytest.param("deepseek", journey, id=f"deepseek-{journey}") for journey in (
        "ask_once", "ask_denied", "ask_missing_item", "ask_with_following", "discovery-opt-in-required",
    )
])
async def test_standalone_discovers_and_commits_one_private_inventory(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
    monkeypatch: pytest.MonkeyPatch, provider_code: str, journey: str,
) -> None:
    cancels = journey in {"ask_cancel_pending", "ask_cancel_approved"}
    rejects_inventory = journey in {"ask_missing_item", "ask_reordered_items"}
    rejects_following = journey == "ask_with_following"
    asks = journey in {"ask_once", "ask_denied", "ask_revoked"} or cancels or rejects_inventory or rejects_following
    explicit = asks or journey == "discovery-opt-in-required"
    deepseek = provider_code == "deepseek"
    if deepseek:
        agent = await configure_deepseek(committed_database, unused_tcp_port, reasoning="none")
    else:
        agent = await configure_agent(committed_database, unused_tcp_port,
                                      email_domain="example.com" if asks else "example.test")
    monkeypatch.setenv("APP_ENV", "test")
    if explicit:
        monkeypatch.delenv(FLAG, raising=False)
    else:
        monkeypatch.setenv(FLAG, "1")
    labels = [item["inputs"]["detail"] for item in ITEMS]
    selected_items = [{"key": str(index), "label": label, "inputs": {"detail": label}}
                      for index, label in enumerate(labels, 1)] if explicit else ITEMS
    answer_password = "Synthetic-one-time-PLAN-password-7"
    answer_headers = None
    approval_privilege = None
    revoke_privilege = None
    outsider_email = None
    email = None
    async with get_db_session() as db:
        await sync_integrated_service_connections(agent.agent)
        connection = (await db.scalars(select(Connection).join(Service).where(
            Connection.agent_id == agent.agent, Connection.active.is_(True), Service.code == "file_sharing"))).one()
        account = connection.id
        if not asks:
            await connections.set_connection_function_state(account, "file_create", "enabled")
        if asks:
            manager = await db.get(User, agent.owner)
            approval_privilege = await db.scalar(select(Privilege.id).where(Privilege.code == "PERMISSION_DECIDE"))
            assert manager and approval_privilege is not None
            email = manager.email
            manager.hashed_password = encrypt_password(answer_password)
            db.add(RolePrivilege(role_id=agent.role, privilege_id=approval_privilege))
            if cancels or journey == "ask_once":
                revoke = (await db.scalars(select(Privilege).where(Privilege.code == "PERMISSION_REVOKE"))).one()
                revoke_privilege = revoke.id
                db.add(RolePrivilege(role_id=agent.role, privilege_id=revoke_privilege))
                if cancels:
                    key = uuid4().hex
                    outsider = User(email=f"plan-revoke-{key}@example.com", is_active=True,
                                    hashed_password=encrypt_password(answer_password))
                    foreign = Role(code=f"plan-revoke-{key}", privileges=[revoke])
                    db.add_all([outsider, foreign])
                    await db.flush()
                    db.add(Assignment(user_id=outsider.id, role_id=foreign.id, is_default=True))
                    outsider_email = outsider.email
        await db.execute(text("UPDATE params SET value='2' WHERE name='TASK_PLAN_MAX_LEAVES'"))
        await db.commit()
    async with _standalone(settings.POSTGRES_DB) as http:
        if asks:
            assert email is not None
            login = await http.post("/api/auth/login-json", json={"email": email, "password": answer_password})
            assert login.status_code == 200, login.text
            answer_headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
        if explicit:
            ordered_list = "".join(f"<li>{escape(label)}</li>" for label in labels)
            response = await http.post("/api/tasks", headers=agent.headers, json={
                "label": "Synthetic PLAN for the stated activities", "agent_id": agent.agent, "ai": True,
                "objective": f"<p>Summarize exactly the four announced activities in order.</p><ol>{ordered_list}</ol>",
                "forced_route": "PLAN",
            })
            assert response.status_code == 201, response.text
            root = UUID(response.json()["id"])
        else:
            root = await submit(http, agent, DEMAND)
    async with committed_database() as db:
        before = await db.get(Task, root)
        assert before and before.status is TaskStatus.CREATE and before.plan is None and before.data
        assert "working_set" not in before.data
        assert await db.scalar(select(Document.id).where(Document.owner_agent_id == agent.agent,
                                                    Document.document_format == "data")) is None

    discovery_reached = asyncio.Event()
    finish_discovery = asyncio.Event()
    requests: list[str] = []

    async def responses(request: web.Request) -> web.Response:
        token = "synthetic-deepseek-key" if deepseek else "synthetic-standalone-key"
        assert request.headers.get("Authorization") == f"Bearer {token}"
        body = await request.json()
        if deepseek:
            assert body == {
                "model": "deepseek-v4-pro", "messages": body["messages"],
                "thinking": {"type": "disabled"}, "stream": True, "stream_options": {"include_usage": True},
            }
            assert [message["role"] for message in body["messages"]] == ["system", "user"]
        else:
            assert body["stream"] is True and "tools" not in body
        prompt = body["messages" if deepseek else "input"][-1]["content"]
        index = len(requests)
        requests.append(prompt)
        if index == 0:
            if deepseek:
                assert "Do not use ordinary groups." in body["messages"][0]["content"]
                assert 'one top-level "following"' not in body["messages"][0]["content"]
            answer = json.dumps({**json.loads(OUTLINE), "following": {
                "label": "Additional work", "objective": "Write a separate suggestion.",
            }}) if rejects_following else OUTLINE
        elif index == 1:
            async with committed_database() as db:
                group, discovery = await tree(db, root)
                assert await document_for(db, discovery.id) is None
            proposed = selected_items[:-1] if journey == "ask_missing_item" else (
                list(reversed(selected_items)) if journey == "ask_reordered_items" else selected_items
            )
            manifest = {"schema_version": "galaris.collection/v1", "collection_task": f"galaris://task/{group.id}",
                        "complete": True, "item_count": len(proposed), "items": proposed}
            assert f"galaris://task/{group.id}" in prompt
            assert all(label in prompt for label in labels)
            discovery_reached.set()
            await finish_discovery.wait()
            answer = json.dumps(manifest if journey != "invented_item" else {**manifest, "items": [
                *ITEMS[:-1], {"key": "outside", "label": "Unlisted activity", "inputs": {"detail": "Not in the demand"}},
            ]})
        else:
            answer = f"Published synthetic result {index}."
        if deepseek:
            call = {"id": f"chatcmpl_synthetic_inventory_{index}", "object": "chat.completion.chunk",
                    "model": "deepseek-v4-pro"}
            payload = chat_data({**call, "choices": [
                {"index": 0, "delta": {"role": "assistant", "content": answer}, "finish_reason": None},
            ], "usage": None}) + chat_data({**call, "choices": [
                {"index": 0, "delta": {"content": None}, "finish_reason": "stop"},
            ], "usage": {"prompt_tokens": 8, "completion_tokens": 4, "total_tokens": 12,
                         "prompt_cache_hit_tokens": 3, "prompt_cache_miss_tokens": 5,
                         "prompt_tokens_details": {"cached_tokens": 3}}}) + b"data: [DONE]\n\n"
            return web.Response(body=payload, content_type="text/event-stream")
        return web.Response(body=event({"type":"response.output_text.delta","output_index":0,"delta":answer}) + event({
            "type":"response.completed", "response":{"id":f"resp_inventory_native_{index}","status":"completed",
                "output":[],"usage":{"input_tokens":8,"output_tokens":4,"total_tokens":12,
                    "input_tokens_details":{"cached_tokens":3}}}}), content_type="text/event-stream")

    app = web.Application()
    app.router.add_post("/v1/chat/completions" if deepseek else "/v1/responses", responses)
    runner = web.AppRunner(app)
    await runner.setup()
    barrier = committed_database()
    request_id = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with scheduler() as (worker, http):
            if journey == "discovery-opt-in-required" or rejects_following:
                if deepseek and not rejects_following:
                    await asyncio.sleep(.8)
                    async with committed_database() as db:
                        failed = await db.get(Task, root)
                        assert failed and failed.status is TaskStatus.CREATE and failed.attempt_count == 0
                else:
                    failed = await settled(committed_database, root, TaskStatus.ERROR)
                assert failed.plan is None and failed.data and "working_set" not in failed.data
                assert len(requests) == (0 if deepseek and not rejects_following else 1)
                async with committed_database() as db:
                    assert await db.scalar(select(Task.id).where(Task.parent_id == root)) is None
                    assert await db.scalar(select(Document.id).where(Document.owner_agent_id == agent.agent)) is None
                    assert await db.scalar(select(ActionAuthorization.id).where(
                        ActionAuthorization.agent_id == agent.agent,
                    )) is None
                return
            try:
                async with asyncio.timeout(8):
                    await discovery_reached.wait()
            except TimeoutError:
                async with committed_database() as db:
                    failed = await db.get(Task, root)
                    assert failed
                    raise AssertionError(f"No live inventory discovery after PLAN POST. Root {failed.status}, "
                                         f"provider requests {len(requests)}.") from None
            async with committed_database() as db:
                group, discovery = await tree(db, root)
                discovered = discovery.id
            if journey == "revoked_before_assoc":
                async with get_db_session():
                    await connections.set_connection_function_state(account, "file_create", "ask")
            elif journey == "failure_before_assoc":
                # The sequence evidence survives the deliberate rollback, so
                # this verifies a failure *after* Document insertion.
                async with committed_database.begin() as db:
                    await db.execute(text("CREATE SEQUENCE inventory_failure_seen"))
                    await db.execute(text("""
                        CREATE FUNCTION fail_inventory_association() RETURNS trigger LANGUAGE plpgsql AS $$
                        BEGIN
                           IF NEW.id=TG_ARGV[0]::uuid AND OLD.data->'working_set' IS NULL
                              AND NEW.data->'working_set' IS NOT NULL AND EXISTS (SELECT FROM documents
                                WHERE split_part(creation_key, chr(58), 4)=TG_ARGV[1]) THEN
                               PERFORM nextval('inventory_failure_seen');
                               RAISE EXCEPTION 'synthetic association failure after Data creation';
                           END IF;
                           RETURN NEW;
                        END $$
                        """))
                    await db.execute(text("CREATE TRIGGER break_inventory_association BEFORE UPDATE ON tasks"
                                          f" FOR EACH ROW EXECUTE FUNCTION fail_inventory_association('{root}','{discovered}')"))
            elif journey == "lost_ack":
                # The existing scheduler owner lock stops the first item wave,
                # but lets the already claimed discovery publish its receipt.
                await barrier.execute(text("SELECT pg_advisory_xact_lock(:namespace,:agent)"),
                                      {"namespace": 0x47414C, "agent": agent.agent})
            finish_discovery.set()
            call = await ledger(committed_database, discovered, True, "agent.exec")
            if rejects_inventory:
                failed = await settled(committed_database, root, TaskStatus.ERROR)
                assert failed.data and "working_set" not in failed.data and len(requests) == 2
                async with committed_database() as db:
                    assert await document_for(db, discovered) is None
                    assert await db.scalar(select(ActionAuthorization.id).where(
                        ActionAuthorization.agent_id == agent.agent,
                    )) is None
                    assert list(await db.scalars(select(Task.id).where(Task.parent_id == group.id))) == [discovered]
                return
            saved_identity = None
            if asks:
                assert answer_headers is not None
                async with asyncio.timeout(8):
                    while request_id is None:
                        inbox = await http.get("/api/services/action-authorizations", headers=answer_headers,
                            params={"agent_id": agent.agent, "status": "pending"})
                        assert inbox.status_code == 200, inbox.text
                        questions = inbox.json()["items"]
                        if questions:
                            [question] = questions
                            assert question["capability_name"] == "file_create"
                            assert question["approver_user_id"] == agent.owner
                            assert "arguments" not in question and "encrypted_arguments" not in question
                            assert "items" not in question["preview"]
                            request_id = UUID(question["id"])
                        else:
                            await asyncio.sleep(.03)
                async with committed_database() as db:
                    assert await document_for(db, discovered) is None and len(requests) == 2
                    held = await db.get(Task, discovered)
                    assert held and held.status is TaskStatus.EXEC and held.paused and held.data
                    assert held.data["pause_reasons"] == ["approval"]
                    attempt = await db.get(TaskAttempt, call.task_attempt_id)
                    assert attempt and attempt.data["native_inventory_authorization"] == str(request_id)
                    operation = await db.get(ActionAuthorization, request_id)
                    assert operation and operation.encrypted_arguments and operation.status == "pending"
                    payload = json.loads(get_encryption_service().decrypt(operation.encrypted_arguments))
                    assert operation.operation_key == fingerprint((
                        agent.agent, "internal", f"task:{discovered}", str(call.id), "mcp", "tool", "file_create", account,
                    ))
                    assert operation.fingerprint == fingerprint(payload)
                    assert payload["path"] == "data://" and payload["encoding"] == "utf-8"
                    assert payload["name"] == group.label and json.loads(payload["content"])["items"] == selected_items
            if journey == "lost_ack":
                published = await settled(committed_database, discovered, TaskStatus.SUCCESS)
                assert published.execution_result
                async with committed_database() as db:
                    saved = await document_for(db, discovered)
                    assert saved and published.execution_result["result"] == json.dumps(
                        {"inventory_uri": f"data://{saved.id}"}, separators=(",", ":"))
                    saved_identity = saved.id
            elif journey == "failure_before_assoc":
                async with asyncio.timeout(8):
                    while True:
                        async with committed_database() as db:
                            if await db.scalar(text("SELECT is_called FROM inventory_failure_seen")):
                                break
                        await asyncio.sleep(.02)
            elif journey == "invented_item":
                await settled(committed_database, discovered, TaskStatus.ERROR)
            else:
                await asyncio.sleep(.8)
            worker.kill()
            await worker.wait()
        await barrier.rollback()

        if journey != "lost_ack":
            async with committed_database.begin() as db:
                pending = await db.get(Task, root)
                assert pending and pending.data and "working_set" not in pending.data
                assert await document_for(db, discovered) is None and len(requests) == 2
                assert await db.scalar(select(DocumentRevision.id).where(DocumentRevision.author_agent_id == agent.agent)) is None
                if journey in {"revoked_before_assoc", "invented_item"}:
                    return
                if journey == "failure_before_assoc":
                    await db.execute(text("DROP TRIGGER break_inventory_association ON tasks"))
                    await db.execute(text("UPDATE tasks SET lease_expires_at=clock_timestamp()-interval '1 second'"
                                          " WHERE id=:discovery"), {"discovery": discovered})

        if journey in {"ask_once", "ask_denied", "ask_cancel_approved"}:
            assert request_id and answer_headers and approval_privilege is not None
            async with _standalone(settings.POSTGRES_DB) as reviewer:
                approval = f"/api/services/action-authorizations/{request_id}"
                assert (await reviewer.get(approval)).status_code == 401
                pending = await reviewer.get(approval, headers=answer_headers)
                assert pending.status_code == 200 and pending.json()["can_answer"], pending.text
                assert "encrypted_arguments" not in pending.json()
                assert pending.json()["can_remember"] is False
                approved = journey != "ask_denied"
                async with committed_database.begin() as db:
                    grant = await db.get(RolePrivilege, (agent.role, approval_privilege))
                    assert grant is not None
                    await db.delete(grant)
                revoked = await reviewer.post(
                    f"{approval}/answer", headers=answer_headers, json={"approved": approved, "remember": False},
                )
                assert revoked.status_code == 403, revoked.text
                async with committed_database.begin() as db:
                    question = await db.get(ActionAuthorization, request_id)
                    assert question and question.status == "pending" and question.decided_at is None
                    assert await document_for(db, discovered) is None
                    db.add(RolePrivilege(role_id=agent.role, privilege_id=approval_privilege))
                remembered = await reviewer.post(
                    f"{approval}/answer", headers=answer_headers, json={"approved": approved, "remember": True},
                )
                assert remembered.status_code == 409, remembered.text
                answers = await asyncio.gather(*(
                    reviewer.post(f"{approval}/answer", headers=answer_headers,
                        json={"approved": approved, "remember": False}) for _ in range(2)
                ))
                assert sorted(response.status_code for response in answers) == [200, 409], [
                    response.text for response in answers
                ]
                [accepted] = [response for response in answers if response.status_code == 200]
                assert accepted.json() == {"accepted": True}
                replay = await reviewer.post(
                    f"{approval}/answer", headers=answer_headers, json={"approved": not approved, "remember": False},
                )
                assert replay.status_code == 409, replay.text

        if cancels:
            assert request_id and answer_headers and revoke_privilege is not None and outsider_email is not None
            path = f"/api/services/action-authorizations/{request_id}"
            initial_status = "approved" if journey == "ask_cancel_approved" else "pending"
            async with _standalone(settings.POSTGRES_DB) as reviewer:
                detail = await reviewer.get(path, headers=answer_headers)
                assert detail.status_code == 200 and detail.json()["status"] == initial_status
                anonymous = await reviewer.post(f"{path}/cancel")
                assert (detail.json()["can_cancel"], anonymous.status_code) == (True, 401), anonymous.text
                assert "encrypted_arguments" not in detail.json() and "arguments" not in detail.json()
                login = await reviewer.post("/api/auth/login-json", json={"email":outsider_email, "password":answer_password})
                assert login.status_code == 200, login.text
                foreign = {"Authorization":f"Bearer {login.json()['access_token']}"}
                reviewer.cookies.clear()
                denied = await reviewer.post(f"{path}/cancel", headers=foreign)
                assert denied.status_code == 404, denied.text
                async with committed_database.begin() as db:
                    grant = await db.get(RolePrivilege, (agent.role, revoke_privilege))
                    assert grant is not None
                    await db.delete(grant)
                refused = await reviewer.post(f"{path}/cancel", headers=answer_headers)
                assert refused.status_code == 403, refused.text
                async with committed_database.begin() as db:
                    question = await db.get(ActionAuthorization, request_id)
                    assert question and question.status == initial_status and question.cancelled_at is None
                    assert question.encrypted_arguments and question.claimed_at is None
                    assert await document_for(db, discovered) is None
                    decision = question.decided_at
                    db.add(RolePrivilege(role_id=agent.role, privilege_id=revoke_privilege))
                attempts = await asyncio.gather(*(reviewer.post(f"{path}/cancel", headers=answer_headers) for _ in range(2)))
                assert sorted(attempt.status_code for attempt in attempts) == [200, 409], [attempt.text for attempt in attempts]
                [accepted] = [attempt for attempt in attempts if attempt.status_code == 200]
                assert accepted.json() == {"cancelled":True}
                after = await reviewer.get(path, headers=answer_headers)
                assert after.status_code == 200 and after.json()["status"] == "invalidated"
                assert not after.json()["can_cancel"] and not after.json()["can_answer"]
                async with committed_database() as db:
                    operation = await db.get(ActionAuthorization, request_id)
                    assert operation and operation.cancelled_by_user_id == agent.owner and operation.cancelled_at is not None
                    assert operation.cancelled_at == operation.finished_at == operation.wake_due_at
                    assert operation.decided_at == decision and operation.claimed_at is None
                    assert operation.notification_due_at is operation.encrypted_arguments is operation.encrypted_receipt is None
                    assert await document_for(db, discovered) is None

        if journey == "ask_revoked":
            async with get_db_session():
                await connections.set_connection_function_state(account, "file_create", "disabled")

        if journey == "lost_ack":
            # Only consuming the already-published Data is allowed after this restart.
            monkeypatch.delenv(FLAG, raising=False)

        if cancels or journey in {"ask_denied", "ask_revoked"}:
            assert request_id
            async with scheduler():
                finished = await settled(committed_database, root, TaskStatus.ERROR)
                assert finished.data and "working_set" not in finished.data
                async with committed_database() as db:
                    operation = await db.get(ActionAuthorization, request_id)
                    if journey == "ask_denied":
                        assert operation and operation.status == "denied" and operation.decision_source == "human"
                    elif journey == "ask_revoked":
                        assert operation and operation.status == "invalidated" and operation.decision_source is None
                    else:
                        assert operation and operation.status == "invalidated" and operation.cancelled_by_user_id == agent.owner
                        assert operation.decision_source == ("human" if journey == "ask_cancel_approved" else None)
                    assert operation.finished_at and operation.encrypted_arguments is None and operation.encrypted_receipt is None
                    assert operation.mode == "ask"
                    assert await document_for(db, discovered) is None
                    assert list(await db.scalars(select(ActionAuthorization.id).where(
                        ActionAuthorization.agent_id == agent.agent, ActionAuthorization.capability_name == "file_create",
                    ))) == [request_id]
                    stored_call = await db.get(LLMCall, call.id)
                    assert stored_call and stored_call.status == "completed" and stored_call.task_attempt_id == call.task_attempt_id
                assert len(requests) == 2
            return

        async with scheduler() as (_worker, http):
            finished = await settled(committed_database, root, TaskStatus.SUCCESS)
            detail = await http.get(f"/api/tasks/{root}", headers=agent.headers)
            assert detail.status_code == 200 and detail.json()["status"] == "SUCCESS"
            async with committed_database() as db:
                group, discovery = await tree(db, root)
                stored = await document_for(db, discovered)
                assert stored and (saved_identity is None or stored.id == saved_identity)
                assert stored.owner_agent_id == agent.agent and stored.owner_user_id is None and stored.visibility == "private"
                assert stored.revision == 1 and stored.creation_key == f"task-file-create:v1:{agent.agent}:{discovered}:{call.id}"
                assert stored.content and json.loads(stored.content)["items"] == selected_items
                rev = (await db.scalars(select(DocumentRevision).where(DocumentRevision.document_id == stored.id))).one()
                assert rev.revision == 1 and rev.author_agent_id == agent.agent and rev.content_hash == stored.content_hash
                assert group.plan and group.plan["cursor"] == 5 and group.plan["inventory_uri"] == f"data://{stored.id}"
                assert discovery.execution_result and discovery.execution_result["tools_used"] == ["file_create"]
                assert finished.data and finished.execution_result and finished.execution_result["tools_used"] == ["file_create"]
                files = finished.data["working_set"]["resources"]
                assert [(entry["reference"], entry["producer_task_id"], entry["revision"]) for entry in files] == [
                    (f"data://{stored.id}", str(discovered), 1)]
                calls = (await db.scalars(select(LLMCall).where(LLMCall.agent_id == agent.agent).order_by(LLMCall.started_at))).all()
                assert len(calls) == len(requests) == 8
                assert calls[1].id == call.id and calls[1].task_attempt_id == call.task_attempt_id
                if journey == "ask_once":
                    operation = await db.get(ActionAuthorization, request_id)
                    assert operation and operation.status == "completed" and operation.decision_source == "human"
                    assert operation.mode == "ask" and operation.encrypted_arguments is None and operation.encrypted_receipt
                    result = json.loads(get_encryption_service().decrypt(operation.encrypted_receipt))
                    assert result["uri"] == f"data://{stored.id}" and result["revision"] == 1
                    assert result["operation"] == "create" and result["state"] == "created"
                    assert result["size"] == len(stored.content.encode("utf-8"))
                assert [entry.purpose for entry in calls] == ["agent.plan", *["agent.exec"] * 5, *["agent.plan.synthesis"] * 2]
                if deepseek:
                    for index, entry in enumerate(calls):
                        assert entry.provider_code == provider_code and entry.llm_id == agent.model
                        assert entry.upstream_request_id == f"chatcmpl_synthetic_inventory_{index}"
                        assert (entry.input_tokens, entry.output_tokens, entry.cache_read_tokens, entry.total_tokens) == (8, 4, 3, 12)
                        assert entry.cost == pytest.approx((5 * 2 + 3 + 4 * 4) / 1_000_000)
                assert discovery.cost == pytest.approx(call.cost)
                assert finished.cost == pytest.approx(sum(entry.cost for entry in calls))
            if journey == "ask_once":
                assert answer_headers is not None and request_id is not None
                late = await http.post(f"/api/services/action-authorizations/{request_id}/cancel", headers=answer_headers)
                assert late.status_code == 409, late.text
                async with committed_database() as db:
                    completed = await db.get(ActionAuthorization, request_id)
                    assert completed and completed.status == "completed" and completed.cancelled_at is None
                    assert completed.encrypted_receipt and completed.claimed_at is not None
    finally:
        finish_discovery.set()
        await barrier.close()
        await runner.cleanup()


@pytest.mark.asyncio
@pytest.mark.parametrize("journey", [
    "successor-replay", "revoked-successor", "blocked-item", "orphan-bound", "orphan-missing-proof",
])
async def test_standalone_collection_releases_one_text_successor_after_its_group(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
    monkeypatch: pytest.MonkeyPatch, journey: str,
) -> None:
    revoke = journey == "revoked-successor"
    orphan = journey.startswith("orphan-")
    blocked = journey == "blocked-item" or orphan
    agent = await configure_agent(committed_database, unused_tcp_port)
    monkeypatch.setenv(FLAG, "1")
    async with get_db_session() as db:
        await sync_integrated_service_connections(agent.agent)
        account = (await db.scalars(select(Connection).join(Service).where(
            Connection.agent_id == agent.agent, Connection.active.is_(True), Service.code == "file_sharing"))).one()
        await connections.set_connection_function_state(account.id, "file_create", "enabled")
        await db.execute(text("UPDATE params SET value=:value WHERE name='TASK_PLAN_MAX_LEAVES'"),
                         {"value": "3" if blocked else "2"})
        await db.commit()
    items = ITEMS[:3] if blocked else ITEMS[:2]
    demand = "Summarize these announced activities in order, then write one separate takeaway from those summaries. " + " ".join(
        f"{item['key']} — {item['label']}: {item['inputs']['detail']}." for item in items
    )
    tail_objective = "Write one separate takeaway from the verified summaries."
    outline = json.dumps({**json.loads(OUTLINE), "following": {"label": "Takeaway", "objective": tail_objective}})
    group_answer = "The bird seed exchange and community tree walk involve neighbors."
    tail_answer = "The common takeaway is that neighbors can participate in both activities."
    final_answer = "Two activities bring neighbors together through birds and trees."
    prompts: list[str] = []
    reached, release = asyncio.Event(), asyncio.Event()
    async with _standalone(settings.POSTGRES_DB) as http:
        root = await submit(http, agent, demand)

    async def responses(request: web.Request) -> web.Response:
        assert request.headers.get("Authorization") == "Bearer synthetic-standalone-key"
        body = await request.json()
        assert body["stream"] is True and "tools" not in body
        prompt = body["input"][-1]["content"]
        index = len(prompts)
        prompts.append(prompt)
        if index == 0:
            answer = outline
        elif index == 1:
            async with committed_database() as db:
                children = (await db.scalars(select(Task).where(Task.parent_id == root)
                            .order_by(Task.data["plan_step"].as_integer()))).all()
                assert len(children) == 2 and children[1].paused
                assert children[1].attempt_count == 0
                group = children[0]
            assert f"galaris://task/{group.id}" in prompt
            answer = json.dumps({"schema_version": "galaris.collection/v1", "collection_task": f"galaris://task/{group.id}",
                                 "complete": True, "item_count": len(items), "items": items})
        elif index in (2, 3):
            assert items[index - 2]["inputs"]["detail"] in prompt
            if blocked and index == 3:
                reached.set()
                await release.wait()
                answer = "BLOCKED: The second activity lacks a reliable description."
            else:
                answer = f"Verified activity {index - 1}."
        elif index == 4:
            assert "Verified activity 1." in prompt and "Verified activity 2." in prompt
            answer = group_answer
        elif index == 5:
            assert tail_objective in prompt and group_answer in prompt
            reached.set()
            await release.wait()
            answer = tail_answer
        else:
            assert index == 6 and group_answer in prompt and tail_answer in prompt
            answer = final_answer
        return web.Response(body=event({"type": "response.output_text.delta", "output_index": 0, "delta": answer}) + event({
            "type": "response.completed",
            "response": {"id": f"resp_native_collection_successor_{index}", "status": "completed", "output": [],
                         "usage": {"input_tokens": 8, "output_tokens": 4, "total_tokens": 12}},
        }), content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/v1/responses", responses)
    runner = web.AppRunner(server)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with scheduler() as (worker, _http):
            try:
                await asyncio.wait_for(reached.wait(), 10)
            except TimeoutError:
                async with committed_database() as db:
                    pending = await db.get(Task, root)
                    assert pending
                    raise AssertionError(f"Native PLAN did not reach the text successor. "
                                         f"Root {pending.status}, provider requests {len(prompts)}, "
                                         f"error {pending.last_error}.") from None
            async with committed_database.begin() as db:
                group, tail = (await db.scalars(select(Task).where(Task.parent_id == root)
                               .order_by(Task.data["plan_step"].as_integer()))).all()
                assert group.plan and group.plan["inventory_uri"].startswith("data://")
                dataset = UUID(group.plan["inventory_uri"].removeprefix("data://"))
                original_group, group_result = group.id, group.execution_result
                tail_id = tail.id
                if orphan:
                    parked = (await db.scalars(text("SELECT to_jsonb(t) FROM tasks t WHERE t.id IN (:root,:tail)"),
                                              {"root": root, "tail": tail_id})).all()
                    assert len(parked) == 2 and all(snapshot["paused"] for snapshot in parked)
                if blocked:
                    discovery, first, stopped, dependent = (await db.scalars(select(Task).where(Task.parent_id == group.id)
                        .order_by(Task.data["plan_step"].as_integer()))).all()
                    assert group.status is TaskStatus.PLAN and group.plan["cursor"] == 2
                    assert discovery.status is first.status is TaskStatus.SUCCESS
                    assert stopped.status is TaskStatus.EXEC and stopped.execution_result is None
                    assert dependent.status is tail.status is TaskStatus.DISPATCH
                    assert dependent.paused and tail.paused
                    stopped_id, preserved_id, downstream_id = stopped.id, first.id, dependent.id
                    preserved_outcome = first.execution_result
                    interrupted = stopped_id
                else:
                    assert group.status is TaskStatus.SUCCESS and group_result and group_result["result"] == group_answer
                    assert tail.status is TaskStatus.EXEC and tail.execution_result is None
                    interrupted = tail_id
                await db.execute(text("SELECT id FROM tasks WHERE id=:id FOR NO KEY UPDATE"), {"id": root})
                release.set()
                saved = await ledger(committed_database, interrupted, True, "agent.exec")
                worker.kill()
                await worker.wait()
            async with committed_database.begin() as db:
                await db.execute(text("UPDATE tasks SET lease_expires_at=clock_timestamp()-interval '1 second'"
                                      " WHERE id=:id"), {"id": interrupted})
                if revoke:
                    await db.execute(text("UPDATE documents SET owner_agent_id=NULL, owner_user_id=:owner WHERE id=:dataset"),
                                     {"owner": agent.owner, "dataset": dataset})
        async with scheduler() as (settler, http):
            if blocked:
                failed_group = await settled(committed_database, original_group, TaskStatus.ERROR)
                assert failed_group.plan and failed_group.plan["failure_task_id"] == str(stopped_id)
                failed_root = await settled(committed_database, root, TaskStatus.ERROR)
                detail = await http.get(f"/api/tasks/{root}", headers=agent.headers)
                assert detail.status_code == 200 and detail.json()["status"] == "ERROR"
                async with committed_database() as db:
                    first = await db.get(Task, preserved_id)
                    stopped = await db.get(Task, stopped_id)
                    artifact = await db.get(Document, dataset)
                    journal = (await db.scalars(select(LLMCall).where(LLMCall.agent_id == agent.agent))).all()
                    assert first and first.status is TaskStatus.SUCCESS and first.execution_result == preserved_outcome
                    assert stopped and stopped.status is TaskStatus.ERROR and stopped.attempt_count == 1
                    assert len(prompts) == len(journal) == 4 and all(entry.status == "completed" for entry in journal)
                    assert saved.response_text == "BLOCKED: The second activity lacks a reliable description."
                    assert [(entry.id, entry.task_attempt_id, entry.response_text)
                            for entry in journal if entry.task_id == stopped_id] == [
                        (saved.id, saved.task_attempt_id, saved.response_text)
                    ]
                    assert artifact and artifact.revision == 1 and artifact.content
                    assert json.loads(artifact.content)["items"] == items
                    assert failed_root.plan and failed_root.plan["failure_task_id"] == str(original_group)
                    assert failed_root.cost == pytest.approx(sum(entry.cost for entry in journal))
                    for child_id, upstream in ((downstream_id, stopped_id), (tail_id, original_group)):
                        child = await db.get(Task, child_id)
                        assert child and child.data and child.status is TaskStatus.ERROR
                        assert not child.lease_token and child.attempt_count == 0
                        assert child.data["plan_skipped"] is True
                        assert child.data["plan_skipped_after_task_id"] == str(upstream)
                if orphan:
                    # The older scheduler committed the same failed group,
                    # but left the root and its outer dependency untouched.
                    # Recreate only that boundary. The group's evidence,
                    # inner leaves, Data, and provider ledger stay genuine.
                    settler.kill()
                    await settler.wait()
                    async with committed_database.begin() as db:
                        later_root_attempts = (await db.scalars(select(TaskAttempt).where(
                            TaskAttempt.task_id == root, TaskAttempt.attempt_number > 1,
                        ))).all()
                        assert len(later_root_attempts) == 1 and later_root_attempts[0].status == "ERROR"
                        later = later_root_attempts[0]
                        assert await db.scalar(select(LLMCall.id).where(LLMCall.task_attempt_id == later.id)) is None
                        await db.delete(later)
                        for snapshot in parked:
                            await db.execute(text("""
                                UPDATE public.tasks AS t SET
                                    status=saved.status, paused=saved.paused, revision=saved.revision,
                                    data=saved.data, plan=saved.plan, cost=saved.cost, feedback=saved.feedback,
                                    execution_result=saved.execution_result, lifecycle_timing=saved.lifecycle_timing,
                                    attempt_count=saved.attempt_count, consecutive_failures=saved.consecutive_failures,
                                    last_error=saved.last_error, next_attempt_at=saved.next_attempt_at,
                                    lease_token=saved.lease_token, lease_owner=saved.lease_owner,
                                    lease_expires_at=saved.lease_expires_at,
                                    updated_at=saved.updated_at, updated_by=saved.updated_by
                                FROM jsonb_populate_record(NULL::public.tasks, CAST(:snapshot AS jsonb)) saved
                                WHERE t.id=saved.id
                                """), {"snapshot": json.dumps(snapshot)})
                        if journey == "orphan-missing-proof":
                            terminal = (await db.scalars(select(TaskAttempt).where(
                                TaskAttempt.task_id == original_group, TaskAttempt.status == "ERROR",
                            ))).one()
                            assert await db.scalar(select(LLMCall.id).where(LLMCall.task_attempt_id == terminal.id)) is None
                            await db.delete(terminal)
                    async with scheduler() as (_restarted, real_http):
                        if journey == "orphan-bound":
                            resumed = await settled(committed_database, root, TaskStatus.ERROR)
                            assert resumed.cost == pytest.approx(failed_root.cost)
                            assert resumed.execution_result == failed_root.execution_result
                        else:
                            await asyncio.sleep(.8)
                        view = await real_http.get(f"/api/tasks/{root}", headers=agent.headers)
                        assert view.status_code == 200
                        assert view.json()["status"] == ("ERROR" if journey == "orphan-bound" else "PLAN")
                        async with committed_database() as db:
                            group = await db.get(Task, original_group)
                            retained = await db.get(Task, tail_id)
                            assert group and retained and group.revision == failed_group.revision
                            assert group.execution_result == failed_group.execution_result
                            if journey == "orphan-bound":
                                assert retained.status is TaskStatus.ERROR and retained.data and retained.data["plan_skipped"]
                            else:
                                assert retained.status is TaskStatus.DISPATCH and retained.paused and not retained.execution_result
                            after = (await db.scalars(select(LLMCall).where(LLMCall.agent_id == agent.agent))).all()
                            assert {(e.id, e.task_attempt_id, e.response_text, e.cost) for e in after} == {
                                (e.id, e.task_attempt_id, e.response_text, e.cost) for e in journal
                            }
                            assert len(prompts) == 4 and len(after) == 4
                return
            if revoke:
                await asyncio.sleep(.8)
                async with committed_database() as db:
                    held, retained = await db.get(Task, root), await db.get(Task, tail_id)
                    assert held and held.status is TaskStatus.PLAN and held.paused and not held.execution_result
                    assert retained and retained.status is TaskStatus.EXEC and not retained.execution_result
                    group = await db.get(Task, original_group)
                    assert group and group.status is TaskStatus.SUCCESS and group.execution_result == group_result
                    journal = (await db.scalars(select(LLMCall).where(LLMCall.agent_id == agent.agent))).all()
                    assert len(prompts) == len(journal) == 6
                    assert [(entry.id, entry.task_attempt_id) for entry in journal if entry.task_id == tail_id] == [
                        (saved.id, saved.task_attempt_id)
                    ]
                return
            finished = await settled(committed_database, root, TaskStatus.SUCCESS)
            detail = await http.get(f"/api/tasks/{root}", headers=agent.headers)
            assert detail.status_code == 200 and detail.json()["status"] == "SUCCESS"
            async with committed_database() as db:
                group, tail = await db.get(Task, original_group), await db.get(Task, tail_id)
                journal = (await db.scalars(select(LLMCall).where(LLMCall.agent_id == agent.agent)
                                            .order_by(LLMCall.started_at))).all()
                documents = (await db.scalars(select(Document).where(Document.owner_agent_id == agent.agent,
                    Document.document_format == "data"))).all()
                assert group and tail and group.execution_result == group_result
                assert tail.status is TaskStatus.SUCCESS and tail.execution_result and tail.execution_result["result"] == tail_answer
                assert len(documents) == 1 and documents[0].revision == 1 and documents[0].content
                assert json.loads(documents[0].content)["items"] == items
                assert len(prompts) == len(journal) == 7
                assert all(entry.status == "completed" for entry in journal)
                assert [(entry.id, entry.task_attempt_id) for entry in journal if entry.task_id == tail_id] == [
                    (saved.id, saved.task_attempt_id)
                ]
                assert finished.execution_result and finished.execution_result["result"] == final_answer
                assert finished.execution_result["metadata"]["child_task_ids"] == [str(original_group), str(tail_id)]
    finally:
        release.set()
        await runner.cleanup()
