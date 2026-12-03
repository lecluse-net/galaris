"""Run discovery, durable Data creation and both PLAN waves from a real Task POST."""

import asyncio
import json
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
@pytest.mark.parametrize("journey", [
    "lost_ack", "failure_before_assoc", "revoked_before_assoc", "ask_once", "ask_denied", "ask_revoked", "invented_item",
    "ask_cancel_pending", "ask_cancel_approved",
])
async def test_standalone_discovers_and_commits_one_private_inventory(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
    monkeypatch: pytest.MonkeyPatch, journey: str,
) -> None:
    cancels = journey in {"ask_cancel_pending", "ask_cancel_approved"}
    asks = journey in {"ask_once", "ask_denied", "ask_revoked"} or cancels
    agent = await configure_agent(committed_database, unused_tcp_port,
                                  email_domain="example.com" if asks else "example.test")
    monkeypatch.setenv(FLAG, "1")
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
        assert request.headers.get("Authorization") == "Bearer synthetic-standalone-key"
        body = await request.json()
        assert body["stream"] is True and "tools" not in body
        prompt = body["input"][-1]["content"]
        index = len(requests)
        requests.append(prompt)
        if index == 0:
            answer = OUTLINE
        elif index == 1:
            async with committed_database() as db:
                group, discovery = await tree(db, root)
                assert await document_for(db, discovery.id) is None
            manifest = {"schema_version": "galaris.collection/v1", "collection_task": f"galaris://task/{group.id}",
                        "complete": True, "item_count": len(ITEMS), "items": ITEMS}
            assert f"galaris://task/{group.id}" in prompt
            assert all(item["inputs"]["detail"] in prompt for item in ITEMS)
            discovery_reached.set()
            await finish_discovery.wait()
            answer = json.dumps(manifest if journey != "invented_item" else {**manifest, "items": [
                *ITEMS[:-1], {"key": "outside", "label": "Unlisted activity", "inputs": {"detail": "Not in the demand"}},
            ]})
        else:
            answer = f"Published synthetic result {index}."
        return web.Response(body=event({"type":"response.output_text.delta","output_index":0,"delta":answer}) + event({
            "type":"response.completed", "response":{"id":f"resp_inventory_native_{index}","status":"completed",
                "output":[],"usage":{"input_tokens":8,"output_tokens":4,"total_tokens":12,
                    "input_tokens_details":{"cached_tokens":3}}}}), content_type="text/event-stream")

    app = web.Application()
    app.router.add_post("/v1/responses", responses)
    runner = web.AppRunner(app)
    await runner.setup()
    barrier = committed_database()
    request_id = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with scheduler() as (worker, http):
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
                    assert payload["name"] == group.label and json.loads(payload["content"])["items"] == ITEMS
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
                assert stored.content and json.loads(stored.content)["items"] == ITEMS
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
