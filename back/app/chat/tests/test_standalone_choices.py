"""Use the Chat button endpoints with a durable Process-owned choice."""

import asyncio
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import select, text

from app.chat.tests.test_native_facade import _scope
from app.messenger import create_internal_room, set_chat_room_archived
from app.messenger.models import Interaction, Message
from app.process import process_service
from app.process.bpmn import Actor, Flow, Node, Workflow
from app.process.human_requests import deliver_human_requests
from app.process.models import ProcessNodeAttempt, ProcessNodeRun, ProcessRun
from app.process.native_definitions import create
from app.process.tests.test_native_process_execution import inspect_run, listener, until_terminal
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import get_db_session, middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.user_service import encrypt_password
from tests.native_storage import native_storage_mounts as native_storage_mounts


PASSWORD = "Synthetic BPMN choice workshop 72"
QUESTION = "Does the synthetic specimen pass inspection?"


async def _login(client, email):
    client.cookies.clear()
    opened = await client.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
    assert opened.status_code == 200, opened.text
    return {"Authorization": f"Bearer {opened.json()['access_token']}"}


async def _graph_fixture(db):
    agent, human, unrelated = await _scope(db)
    codes = ("CHAT_ACCESS", "CHAT_SEND", "PROCESS_LAUNCH", "PROCESS_READ")
    grants = list(await db.scalars(select(Privilege).where(Privilege.code.in_(codes))))
    assert len(grants) == len(codes)
    role = Role(code=f"synthetic-process-choice-{uuid4().hex[:8]}", privileges=grants)
    db.add(role)
    for user in (human, unrelated):
        user.email = user.email.replace("@example.test", "@example.com")
        user.hashed_password = encrypt_password(PASSWORD)
        user.language = "en"
    await db.flush()
    db.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True) for user in (human, unrelated)])
    graph = Workflow(schema_version="galaris.bpmn/v2",
        actors=[Actor(id="reviewer", name="Synthetic reviewer", kind="human", user_id=human.id)],
        nodes=[Node(id="entry", kind="start"),
               Node(id="confirmation", kind="if", title="Synthetic inspection",
                    config={"mode": "human", "actor": "reviewer", "prompt": QUESTION}),
               Node(id="accept", kind="end"), Node(id="decline", kind="end")],
        flows=[Flow(id="inspect", source="entry", target="confirmation"),
               Flow(id="positive", source="confirmation", target="accept", condition="decision"),
               Flow(id="negative", source="confirmation", target="decline")])
    await db.commit()
    return agent, human, unrelated, graph, role.id, next(p.id for p in grants if p.code == "CHAT_SEND")


@pytest.mark.asyncio
async def test_standalone_choice_reads_a_published_historical_wait_without_taking_its_owner(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    async with get_db_session() as db:
        agent, human, unrelated, graph, _, _ = await _graph_fixture(db)
        definition = await create(actor_agent_id=agent.id, title="Synthetic reviewer choice", graph=graph)
        started = await process_service.start_process(agent_id=agent.id, workflow_id=definition.code, input_data={})
        await process_service.process_start_jobs(engine_code="galaris")
        for _ in range(8):
            await process_service.refresh_run(started.run_id)
            waiting = await db.scalar(select(ProcessNodeAttempt).join(ProcessNodeRun).where(
                ProcessNodeRun.run_id == started.run_id, ProcessNodeAttempt.status == "human_waiting",
            ))
            if waiting is not None:
                break
        assert waiting is not None
        assert await deliver_human_requests() == 1
        choice = await db.scalar(select(Interaction).where(Interaction.metadata_["run_id"].as_string() == str(started.run_id)))
        assert choice is not None and choice.status == "PENDING" and choice.prompt_message_id
        assert choice.user_id == f"user:{human.id}" and choice.metadata_["decision"] is True
        attempt_id, choice_id = waiting.id, choice.id
        prompt = await db.get(Message, UUID(choice.prompt_message_id))
        assert prompt is not None and prompt.direction == "outbound" and str(prompt.messenger_room_id) == choice.room_id
        endpoint = f"/api/chat/rooms/{choice.room_id}/interactions/{choice.id}"
        emails = human.email, unrelated.email
        await db.commit()
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        actor, foreign = [await _login(native, email) for email in emails]
        oracle = await legacy.get(endpoint, headers=actor)
        assert oracle.status_code == 200 and oracle.json()["can_answer"] is True, oracle.text
        expected = {**oracle.json(), "can_answer": False}
        actual = await native.get(endpoint, headers=actor)
        assert actual.status_code == 200 and actual.json() == expected, actual.text
        assert (await native.get(endpoint, headers=foreign)).status_code == 403
        unsupported = await native.post(f"{endpoint}/answer", headers=actor, json={"option_id": "true"})
        assert unsupported.status_code == 501, unsupported.text
        async with committed_database.begin() as writer:
            assert (await writer.get(Interaction, choice_id)).status == "PENDING"
            assert (await writer.get(ProcessNodeAttempt, attempt_id)).status == "human_waiting"
            assert await writer.scalar(select(Message.id).where(
                Message.remote_message_id == f"interaction:{choice_id}:answer",
            )) is None


@pytest.mark.asyncio
@pytest.mark.usefixtures("native_storage_mounts")
async def test_standalone_chat_button_commits_one_process_branch_and_one_receipt_after_restart(committed_database):
    async with get_db_session() as db:
        agent, human, unrelated, graph, role_id, send = await _graph_fixture(db)
        definition = await create(actor_agent_id=agent.id, title="Synthetic reviewer choice", graph=graph)
        code = definition.code
        emails, requester, agent_id = (human.email, unrelated.email), human.id, agent.id
        room = await create_internal_room(actor_user_id=requester, agent_id=agent_id, label="Synthetic admitted private room")
        archived = await create_internal_room(actor_user_id=requester, agent_id=agent_id, label="Synthetic excluded archive")
        assert room is not None and archived is not None
        assert await set_chat_room_archived(requester, archived.id, True) is not None
        room_id, archived_id = room.id, archived.id

    async def evidence(run_id):
        async with committed_database.begin() as db:
            choices = (await db.scalars(select(Interaction).where(
                Interaction.metadata_["run_id"].as_string() == str(run_id),
            ))).all()
            attempts = (await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun).where(
                ProcessNodeRun.run_id == run_id,
            ))).all()
            return choices, attempts

    async with listener() as (before_restart, http):
        actor, foreign = [await _login(http, email) for email in emails]
        opened = await http.post(f"/api/processes/internal/definitions/{code}/runs", headers=actor, json={
            "agent_id": agent_id, "input": {}, "idempotency_key": "synthetic-native-chat-choice",
        })
        assert opened.status_code == 202, opened.text
        run_id = UUID(opened.json()["run_id"])
        async with asyncio.timeout(12):
            while True:
                status = await inspect_run(http, run_id, actor)
                found, attempts = await evidence(run_id)
                if found:
                    break
                assert status["status"] == "running" or status["status"] == "queued", status
                await asyncio.sleep(.075)
        choice, = found
        attempt, = attempts
        assert attempt.status == "human_waiting" and attempt.receipt is None
        assert choice.status == "PENDING" and choice.room_id == str(room_id)
        assert choice.user_id == f"user:{requester}" and choice.prompt_message_id
        choice_id, attempt_id = choice.id, attempt.id
        assert choice.metadata_["attempt_id"] == str(attempt_id)
        messages = f"/api/chat/rooms/{room_id}/messages"
        timeline = await http.get(messages, headers=actor)
        prompt, = timeline.json()["items"]
        assert prompt["id"] == choice.prompt_message_id and prompt["interaction"]["id"] == str(choice.id)
        assert prompt["interaction"]["can_answer"] is True and QUESTION in prompt["text"]
        archive = await http.get(f"/api/chat/rooms/{archived_id}/messages", headers=actor)
        assert archive.status_code == 200 and archive.json()["items"] == []

    endpoint = f"/api/chat/rooms/{room_id}/interactions/{choice_id}"
    answer_url = f"{endpoint}/answer"
    answered = f"interaction:{choice_id}:answer"
    async with listener() as (after_restart, http):
        assert before_restart.returncode is not None and before_restart.pid != after_restart.pid
        state = await http.get(endpoint, headers=actor)
        assert state.status_code == 200 and state.json()["can_answer"] is True
        assert state.json()["status"] == "PENDING"
        assert (await http.get(endpoint, headers=foreign)).status_code == 403
        assert (await http.post(answer_url, headers=foreign, json={"option_id": "true"})).status_code == 403
        wrong_scope = f"/api/chat/rooms/{archived_id}/interactions/{choice_id}/answer"
        assert (await http.post(wrong_scope, headers=actor, json={"option_id": "true"})).status_code in {403, 404}
        assert (await http.post(answer_url, headers=actor, json={"option_id": "skip"})).status_code == 409

        # A deferred write failure happens after the Process owner has staged
        # its receipt. No partial activity or Messenger decision may escape.
        async with committed_database.begin() as db:
            await db.execute(text("""
                CREATE FUNCTION synthetic_choice_commit_gate() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN
                  IF NEW.remote_message_id LIKE 'interaction:%'
                      AND right(NEW.remote_message_id, 7)=concat(chr(58),'answer') THEN
                    IF TG_ARGV[0]='fail' THEN RAISE EXCEPTION 'synthetic Choice commit failure'; END IF;
                    PERFORM pg_advisory_xact_lock(132, 83);
                  END IF;
                  RETURN NEW;
                END $$;
            """))
            await db.execute(text("""
                CREATE CONSTRAINT TRIGGER synthetic_hold_choice AFTER INSERT ON public.messenger_messages
                DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION synthetic_choice_commit_gate('fail');
            """))
        failed = await http.post(answer_url, headers=actor, json={"option_id": "true"})
        assert failed.status_code == 500, failed.text
        found, attempts = await evidence(run_id)
        assert [(row.id, row.status) for row in found] == [(choice_id, "PENDING")]
        assert [(row.id, row.status, row.receipt) for row in attempts] == [(attempt_id, "human_waiting", None)]
        async with committed_database.begin() as db:
            assert await db.scalar(select(Message.id).where(Message.remote_message_id == answered)) is None
            await db.execute(text("DROP TRIGGER synthetic_hold_choice ON public.messenger_messages"))
            await db.execute(text("""
                CREATE CONSTRAINT TRIGGER synthetic_hold_choice AFTER INSERT ON public.messenger_messages
                DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION synthetic_choice_commit_gate('hold');
            """))

        async def revoke():
            async with committed_database.begin() as db:
                await db.execute(text("""/* synthetic_revoke_choice_send */
                    DELETE FROM public.role_privileges WHERE role_id=:role AND privilege_id=:privilege
                """), {"role": role_id, "privilege": send})

        async def wait_on(predicate, **params):
            async with asyncio.timeout(4):
                while True:
                    async with committed_database.begin() as db:
                        if await db.scalar(text(
                            f"SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE pid<>pg_backend_pid() "
                            f"AND wait_event_type='Lock' AND ({predicate}))"
                        ), params):
                            return
                    await asyncio.sleep(.025)

        # The answer holds the grant at the last SQL fence. The concurrent
        # revocation must wait for that commit, then block all further answers.
        async with committed_database.begin() as blocker:
            await blocker.execute(text("SELECT pg_advisory_xact_lock(132, 83)"))
            pid = await blocker.scalar(text("SELECT pg_backend_pid()"))
            async with asyncio.TaskGroup() as pending:
                first = pending.create_task(http.post(answer_url, headers=actor, json={"option_id": "true"}))
                await wait_on(":pid=ANY(pg_blocking_pids(pid))", pid=pid)
                revoked = pending.create_task(revoke())
                await wait_on("query LIKE '%synthetic_revoke_choice_send%'")
                assert not revoked.done()
                await blocker.commit()
        committed = first.result()
        assert committed.status_code == 200 and committed.json()["selected_option_id"] == "true", committed.text
        assert committed.json()["status"] == "RESOLVED" and not committed.json()["can_answer"]
        assert (await http.post(answer_url, headers=actor, json={"option_id": "true"})).status_code == 403
        async with committed_database.begin() as db:
            db.add(RolePrivilege(role_id=role_id, privilege_id=send))
        equal = await asyncio.gather(*(http.post(answer_url, headers=actor, json={"option_id": "true"}) for _ in range(2)))
        assert [(reply.status_code, reply.json()) for reply in equal] == [(200, committed.json())] * 2
        conflict = await http.post(answer_url, headers=actor, json={"option_id": "false"})
        assert conflict.status_code == 409, conflict.text
        assert (await http.get(endpoint, headers=actor)).json() == committed.json()
        done = await until_terminal(http, run_id, actor)
        assert done["status"] == "success", done
        assert done["node_statuses"] == {"entry": "success", "confirmation": "success", "accept": "success"}
        assert done["operational"]["activities"] == []
        history = await http.get(messages, headers=actor)
        [_, response] = history.json()["items"]
        assert response["interaction_answer"] == {"title": choice.title, "reference": choice.reference, "answer": "Yes"}
        async with committed_database.begin() as db:
            answer, = (await db.scalars(select(Message).where(Message.remote_message_id == answered))).all()
            assert answer.requester_user_id == requester and answer.messenger_room_id == room_id
            assert answer.direction == "inbound" and answer.metadata_["selected_option_id"] == "true"
            assert (await db.get(ProcessNodeAttempt, attempt_id)).receipt == {"decision": {"type": "bool", "value": True}}


@pytest.mark.asyncio
@pytest.mark.usefixtures("native_storage_mounts")
async def test_standalone_process_rejects_split_role_before_a_human_wait(committed_database):
    async with get_db_session() as db:
        agent, assignee, manager, graph, chat_role_id, _ = await _graph_fixture(db)
        room = await create_internal_room(actor_user_id=assignee.id, agent_id=agent.id)
        assert room is not None
        global_grant = (await db.scalars(select(Privilege).where(Privilege.code == "AGENT_MANAGE_ALL"))).one()
        detached_role = Role(code=f"synthetic-detached-dialogue-{uuid4().hex[:8]}", privileges=[global_grant])
        db.add(detached_role)
        await db.flush()
        db.add(Assignment(user_id=assignee.id, role_id=detached_role.id))
        # A previous manager still owns the historical room, but only the
        # new manager can launch, and neither of the assignee's roles alone
        # presently authorizes both the dialogue and the button.
        agent.user_id = manager.id
        await db.commit()
        definition = await create(actor_agent_id=agent.id, title="Synthetic split-role wait", graph=graph)
        code, agent_id, manager_email, global_id = definition.code, agent.id, manager.email, global_grant.id

    async with listener() as (_, http):
        manager = await _login(http, manager_email)
        launch = f"/api/processes/internal/definitions/{code}/runs"
        request = {"agent_id": agent_id, "input": {}, "idempotency_key": "synthetic-split-role"}
        refused = await http.post(launch, headers=manager, json=request)
        assert refused.status_code == 422 and refused.json()["detail"] == "No active private conversation with the assigned human", refused.text
        async with committed_database.begin() as db:
            assert await db.scalar(select(ProcessRun.id).where(ProcessRun.launcher_agent_id == agent_id)) is None
            db.add(RolePrivilege(role_id=chat_role_id, privilege_id=global_id))
        accepted = await http.post(launch, headers=manager, json=request)
        assert accepted.status_code == 202, accepted.text
