"""Verify terminal Task archival and live-only restore on native HTTP and Socket."""

import asyncio
from contextlib import AsyncExitStack
from datetime import datetime, timedelta, timezone
from hashlib import sha256
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.document import Document
from app.goal.models import Goal, GoalCycle, GoalCycleStatus, GoalCycleTrigger, GoalStatus, GoalVerdict
from app.llm.models import LLMCall
from app.task.models import Task, TaskAttempt, TaskStatus
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.params import Param, Params, runtime_settings
from core.socket.tests.socket_wire import Client
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user.models import User
from core.user.user_service import encrypt_password
from tests.native_storage import native_storage_mounts as native_storage_mounts


_EVENTS = ("task.delete", "task.restore")
_PASSWORD = "Synthetic task archival password 892"


def _client(events: tuple[str, ...] = _EVENTS) -> Client:
    client = Client()
    for event in events:
        client.socket.on(event, lambda payload, event=event: client.events.put_nowait((event, payload)))
    return client


@pytest.mark.asyncio
@pytest.mark.usefixtures("native_storage_mounts")
async def test_native_terminal_archival_preserves_boundaries_and_commit_scoped_socket_events(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "fr")
    email = "synthetic-native-task-archive@example.com"
    neighbor_email = "synthetic-native-task-archive-neighbor@example.com"
    stamp = datetime(2026, 8, 14, 8, 5, 0, tzinfo=timezone.utc)
    raw_trace = "Synthetic partial model response to keep in the historical ledger"
    usage = {"_galaris_cost": {"version": "llm-cost/v1", "source": "provider"}, "synthetic": 3}

    async with committed_database.begin() as writer:
        grants = {item.code: item for item in await writer.scalars(select(Privilege).where(
            Privilege.code.in_(["TASK_ACCESS", "TASK_EDIT"]),
        ))}
        editor = Role(code="synthetic-task-archive-edit", privileges=list(grants.values()))
        reader = Role(code="synthetic-task-archive-read", privileges=[grants["TASK_ACCESS"]])
        user = User(email=email, hashed_password=encrypt_password(_PASSWORD), is_active=True, language="fr")
        neighbor = User(email=neighbor_email, hashed_password=encrypt_password(_PASSWORD), is_active=True, language="fr")
        title = Title(label="Synthetic Task archival", gender="F")
        writer.add_all([editor, reader, user, neighbor, title])
        await writer.flush()
        edit_assignment = Assignment(user_id=user.id, role_id=editor.id, is_default=True)
        writer.add_all([edit_assignment, Assignment(user_id=neighbor.id, role_id=editor.id, is_default=True),
                        Assignment(user_id=user.id, role_id=reader.id)])
        agent = Agent(user_id=user.id, title_id=title.id, code="synthetic-archive-owner",
                      first_name="Synthetic", last_name="Archive owner")
        outside = Agent(user_id=neighbor.id, title_id=title.id, code="synthetic-archive-neighbor",
                        first_name="Synthetic", last_name="Outside owner")
        writer.add_all([agent, outside])
        await writer.flush()
        root = Task(agent_id=agent.id, label="Synthetic terminal archive root", status=TaskStatus.SUCCESS,
                    updated_at=stamp, updated_by=neighbor.id, data={"durable": "root"})
        blocked = Task(agent_id=agent.id, label="Synthetic terminal root with active child", status=TaskStatus.SUCCESS)
        live = Task(agent_id=agent.id, label="Synthetic still live restore target", status=TaskStatus.SUCCESS,
                    updated_by=neighbor.id, updated_at=stamp)
        writer.add_all([root, blocked, live])
        await writer.flush()
        child = Task(agent_id=agent.id, parent_id=root.id, label="Synthetic first terminal child",
                     status=TaskStatus.ERROR, created_at=stamp, data={"durable": "child"})
        sibling = Task(agent_id=agent.id, parent_id=root.id, label="Synthetic second terminal child",
                       status=TaskStatus.SUCCESS, created_at=stamp + timedelta(seconds=1))
        delegated = Task(agent_id=outside.id, parent_id=root.id, label="Synthetic delegated outside branch",
                         status=TaskStatus.EXEC)
        historical_boundary = Task(agent_id=agent.id, parent_id=root.id, label="Synthetic already archived branch",
                                   status=TaskStatus.ERROR, deleted_at=stamp)
        lease = uuid4()
        active = Task(agent_id=agent.id, parent_id=blocked.id, label="Synthetic still leased worker", status=TaskStatus.EXEC,
                      lease_token=lease, lease_owner="synthetic-worker", lease_expires_at=datetime(2099, 1, 1, tzinfo=timezone.utc))
        writer.add_all([child, sibling, delegated, historical_boundary, active])
        await writer.flush()
        grandchild = Task(agent_id=agent.id, parent_id=child.id, label="Synthetic terminal grandchild", status=TaskStatus.SUCCESS)
        owner_below_delegated = Task(agent_id=agent.id, parent_id=delegated.id, label="Synthetic return across foreign branch")
        owner_below_history = Task(agent_id=agent.id, parent_id=historical_boundary.id, label="Synthetic under archived boundary")
        attempt = TaskAttempt(task_id=active.id, attempt_number=1, phase="EXEC", status="CLAIMED",
                              worker_id="synthetic-worker", lease_token=lease)
        running = LLMCall(task_id=child.id, status="running", response_text=raw_trace, started_at=stamp,
                          total_tokens=81, cost=0.25, inference_cost=0.25, usage=usage, error="")
        neighbor_trace = LLMCall(task_id=delegated.id, status="running", response_text=raw_trace, started_at=stamp)
        writer.add_all([grandchild, owner_below_delegated, owner_below_history, attempt, running, neighbor_trace])
        await writer.merge(Param(name=Params.DEFAULT_LANGUAGE, value="fr"))
        await writer.flush()
        order = [grandchild.id, child.id, sibling.id, root.id]
        versions = {task.id: task.revision for task in (grandchild, child, sibling, root, active)}
        preserved = [delegated.id, owner_below_delegated.id, owner_below_history.id]
        root_id, blocked_id, live_id, active_id = root.id, blocked.id, live.id, active.id
        owner_id, other_id, agent_id = user.id, neighbor.id, agent.id
        read_role_id, edit_id = reader.id, edit_assignment.id
        trace_id, other_trace_id, attempt_id = running.id, neighbor_trace.id, attempt.id

    async with (
        mounted_socket() as (_, endpoint),
        httpx.AsyncClient(base_url=endpoint, timeout=5, trust_env=False) as http,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        AsyncExitStack() as stack,
    ):
        await expect_listener(endpoint, "socket_task_archival_listener")

        async def token(address: str) -> str:
            http.cookies.clear()
            login = await http.post("/api/auth/login-json", json={"email": address, "password": _PASSWORD})
            assert login.status_code == 200
            return login.json()["access_token"]

        def bearer(value: str) -> dict[str, str]:
            return {"Authorization": f"Bearer {value}"}

        owner_token, neighbor_token = await token(email), await token(neighbor_email)
        owner_headers, neighbor_headers = bearer(owner_token), bearer(neighbor_token)
        selected = await legacy.post("/api/authorize/switch-role", headers=owner_headers, json={"role_id": read_role_id})
        assert selected.status_code == 200
        reader_token = selected.json()["access_token"]

        async def socket(access: str) -> Client:
            return await stack.enter_async_context(_client().connect(
                endpoint, {"token": access, "events": list(_EVENTS)}, ["polling", "websocket"],
            ))

        owner_socket, reader_socket, other_socket = [await socket(value) for value in (owner_token, reader_token, neighbor_token)]
        root_url = f"/api/tasks/{root_id}"
        live_url = f"/api/tasks/{live_id}/restore"

        assert (await http.delete(root_url)).status_code == 401
        assert (await http.delete(root_url, headers=bearer(reader_token))).status_code == 403
        assert (await http.delete(root_url, headers=neighbor_headers)).status_code == 404
        assert (await http.post(live_url, headers=neighbor_headers)).status_code == 404
        rejected = await http.delete(f"/api/tasks/{blocked_id}", headers=owner_headers)
        assert rejected.status_code == 501
        for observer in (owner_socket, reader_socket, other_socket):
            await observer.expect_no_event()
        async with committed_database() as db:
            saved = await db.get(Task, active_id)
            pending = await db.get(TaskAttempt, attempt_id)
            assert saved is not None and saved.deleted_at is None and saved.lease_token == lease
            assert saved.revision == versions[active_id] and pending is not None and pending.status == "CLAIMED"

        # A concurrent trace write cannot cause a successful but incomplete
        # archival. The original task and running call remain retryable.
        async with committed_database.begin() as locker:
            await locker.execute(select(LLMCall.id).where(LLMCall.id == trace_id).with_for_update())
            assert (await http.delete(root_url, headers=owner_headers)).status_code == 409
        await owner_socket.expect_no_event()

        # The root is deliberately the last archived row. Fail its write
        # after child rows, trace cancellation and NOTIFY have been staged.
        async with committed_database.begin() as db:
            await db.execute(text("""
                CREATE FUNCTION synthetic_block_archive() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN
                    IF NEW.label = 'Synthetic terminal archive root' AND NEW.deleted_at IS NOT NULL THEN
                        RAISE EXCEPTION 'synthetic root update rejected';
                    END IF;
                    RETURN NEW;
                END $$;
            """))
            await db.execute(text("""
                CREATE TRIGGER synthetic_archive_failure BEFORE UPDATE ON public.tasks
                FOR EACH ROW EXECUTE FUNCTION synthetic_block_archive();
            """))
        assert (await http.delete(root_url, headers=owner_headers)).status_code == 500
        for observer in (owner_socket, reader_socket, other_socket):
            await observer.expect_no_event()
        async with committed_database.begin() as db:
            rows = {task.id: task for task in await db.scalars(select(Task).where(Task.id.in_(order)))}
            assert set(rows) == set(order) and all(rows[id].revision == versions[id] for id in order)
            record = await db.get(LLMCall, trace_id)
            assert record is not None and record.status == "running" and record.completed_at is None
            await db.execute(text("DROP TRIGGER synthetic_archive_failure ON public.tasks"))
            await db.execute(text("DROP FUNCTION synthetic_block_archive()"))

        response = await http.delete(root_url, headers=owner_headers)
        assert response.status_code == 204 and response.content == b""
        for observer in (owner_socket, reader_socket):
            for id in order:
                assert await asyncio.wait_for(observer.events.get(), 4) == (
                    "task.delete", {"data": {"id": str(id), "agent_id": agent_id}},
                )
        await other_socket.expect_no_event()
        async with committed_database() as db:
            rows = {task.id: task for task in await db.scalars(select(Task).where(Task.id.in_([*order, *preserved]))
                                                             .execution_options(include_historized=True))}
            for id in order:
                assert rows[id].deleted_at is not None and rows[id].deleted_by == owner_id
                assert rows[id].revision == versions[id] + 1
            assert rows[root_id].updated_at == stamp and rows[root_id].updated_by == other_id
            assert rows[root_id].status == TaskStatus.SUCCESS and rows[root_id].data == {"durable": "root"}
            assert all(rows[id].deleted_at is None for id in preserved)
            closed = await db.get(LLMCall, trace_id)
            untouched = await db.get(LLMCall, other_trace_id)
            assert closed is not None and closed.status == "cancelled" and closed.completed_at is not None
            assert closed.updated_by == owner_id and closed.duration > 0.0
            assert closed.error == "LLM trace stopped because its Task was deleted."
            assert (closed.response_text, closed.total_tokens, closed.cost, closed.usage) == (raw_trace, 81, 0.25, usage)
            assert untouched is not None and untouched.status == "running"

        for method, suffix in (("GET", ""), ("DELETE", ""), ("POST", "/restore")):
            rust = await http.request(method, f"{root_url}{suffix}", headers=owner_headers)
            python = await legacy.request(method, f"{root_url}{suffix}", headers=owner_headers)
            assert rust.status_code == python.status_code == 404 and rust.json() == python.json()
        await owner_socket.expect_no_event()

        # Real Python selects live rows only. Preserve its live history hook
        # and notification, without silently opening actual archived Tasks.
        old = await http.get(live_url.removesuffix("/restore"), headers=owner_headers)
        restored = await http.post(live_url, headers=owner_headers)
        assert restored.status_code == 200
        current = restored.json()
        assert current["status"] == "SUCCESS" and current["updated_by"] == owner_id
        assert current["revision"] == old.json()["revision"] + 1
        same = await legacy.post(live_url, headers=owner_headers)
        assert same.status_code == 200 and same.json() == current
        for observer in (owner_socket, reader_socket):
            assert await asyncio.wait_for(observer.events.get(), 4) == ("task.restore", {"data": current})
        await other_socket.expect_no_event()

        async with committed_database.begin() as db:
            await db.execute(delete(Assignment).where(Assignment.id == edit_id))
        assert (await http.post(live_url, headers=owner_headers)).status_code == 403
        await reader_socket.expect_no_event()


@pytest.mark.asyncio
@pytest.mark.usefixtures("native_storage_mounts")
async def test_stopping_active_subtree_closes_goal_and_resolves_live_waits(
    committed_database: async_sessionmaker[AsyncSession],
) -> None:
    """Stop before archive, preserve costs and wake only the related live work."""
    now = datetime.now(timezone.utc)
    lease, run, judge = uuid4(), uuid4(), uuid4()
    address = "synthetic-goal-archive@example.com"
    outside_address = "synthetic-goal-archive-neighbor@example.com"
    async with committed_database.begin() as writer:
        codes = list(await writer.scalars(select(Privilege).where(Privilege.code.in_(
            ["TASK_EDIT", "TASK_ACCESS", "GOAL_ACCESS"],
        ))))
        role = Role(code="synthetic-goal-archive-role", privileges=codes)
        user = User(email=address, hashed_password=encrypt_password(_PASSWORD), is_active=True, language="fr")
        outside = User(email=outside_address, hashed_password=encrypt_password(_PASSWORD), is_active=True, language="fr")
        title = Title(label="Synthetic goal archive", gender="F")
        writer.add_all([role, user, outside, title])
        await writer.flush()
        writer.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True),
                        Assignment(user_id=outside.id, role_id=role.id, is_default=True)])
        agent = Agent(user_id=user.id, title_id=title.id, code="synthetic-goal-archive-agent",
                      first_name="Synthetic", last_name="Goal archive")
        writer.add(agent)
        await writer.flush()
        goals = []
        for label in ("Synthetic own Goal", "Synthetic downstream Goal"):
            body = "<p>Synthetic tracking</p>"
            doc_id, goal_id = uuid4(), uuid4()
            writer.add(Document(id=doc_id, title=label, owner_agent_id=agent.id, provider_code="native",
                                resource_id=uuid4().hex, content=body, content_profile_version=1,
                                content_hash=sha256(body.encode()).hexdigest(), size_bytes=len(body.encode()),
                                deletion_protected=True,
                                metadata_={"goal_id": str(goal_id), "goal_document_kind": "tracking"}))
            await writer.flush()
            goal = Goal(id=goal_id, title=label, description="<p>Synthetic goal</p>", agent_id=agent.id,
                        tracking_document_id=doc_id, parent_goal_id=goals[0].id if goals else None,
                        status=GoalStatus.ERROR if not goals else GoalStatus.ACTIVE, cycle_delay_seconds=300,
                        pause_reason="synthetic-error" if not goals else None,
                        last_error="synthetic error" if not goals else None,
                        manual_run_requested_at=now if not goals else None)
            goals.append(goal)
            writer.add(goal)
            await writer.flush()
        goal, downstream = goals
        standing = Task(label="Synthetic plan parent", agent_id=agent.id, status=TaskStatus.PLAN, paused=True,
                        data={"pause_reasons": ["plan"], "durable": "keep"})
        waiting = Task(label="Synthetic collaboration parent", agent_id=agent.id, status=TaskStatus.DISPATCH,
                       paused=True, data={"pause_reasons": ["await"], "language": "fr"})
        writer.add_all([standing, waiting])
        await writer.flush()
        awaited = Task(label="Synthetic peer wait", agent_id=agent.id, parent_id=waiting.id,
                       status=TaskStatus.DISPATCH, paused=True, data={"pause_reasons": ["await"], "language":"fr",
                                                                    "awaiting_reply": {"peer_display": "Synthetic peer"}})
        writer.add(awaited)
        await writer.flush()
        target = Task(label="Synthetic leased archive source", agent_id=agent.id, parent_id=standing.id,
                      status=TaskStatus.EXEC, lease_token=lease, lease_owner="standalone-task/v1",
                      lease_expires_at=now + timedelta(minutes=5), cancel_requested=True,
                      next_attempt_at=now + timedelta(minutes=7), goal_id=goal.id, cost=0.25,
                      data={"retention_reasons": ["goal_judgement", "stale_marker"], "durable": "keep",
                            "_agent_run_identity": {"request_run_id": str(run), "task_admission": "standalone-task/v1"},
                            "resolves_await": str(awaited.id)})
        writer.add(target)
        await writer.flush()
        child = Task(label="Synthetic queued child", agent_id=agent.id, parent_id=target.id,
                     created_at=now, status=TaskStatus.CREATE, paused=True, data={"pause_reasons": ["user"], "keep": 42})
        retained = Task(label="Synthetic retained completed child", agent_id=agent.id, parent_id=target.id,
                        created_at=now + timedelta(seconds=1), status=TaskStatus.SUCCESS, feedback="Synthetic completed output",
                        data={"retention_reasons": ["stale_marker"]})
        cycle = GoalCycle(goal_id=goal.id, task_id=target.id, sequence=1, status=GoalCycleStatus.RUNNING,
                          lease_token=judge, lease_owner="synthetic-judge", lease_expires_at=now + timedelta(minutes=5),
                          judge_cost=0.125, task_cost=97.0, evidence=["synthetic old judgement"])
        attempt = TaskAttempt(task_id=target.id, attempt_number=1, phase="EXEC", status="CLAIMED",
                              worker_id="standalone-task/v1", lease_token=lease,
                              data={"agent_run": {"request_run_id": str(run), "task_admission": "standalone-task/v1"}})
        writer.add_all([child, retained, attempt, cycle])
        await writer.flush()
        owner_id, agent_id = user.id, agent.id
        target_id, attempt_id, cycle_id = target.id, attempt.id, cycle.id
        child_id, retained_id, standing_id, waiting_id, awaited_id = child.id, retained.id, standing.id, waiting.id, awaited.id
        goal_id, downstream_id = goal.id, downstream.id

    async with (
        mounted_socket() as (_, endpoint),
        httpx.AsyncClient(base_url=endpoint, timeout=5, trust_env=False) as http,
        AsyncExitStack() as stack,
    ):
        await expect_listener(endpoint, "socket_task_archival_listener")
        await expect_listener(endpoint, "socket_goal_listener")
        login = await http.post("/api/auth/login-json", json={"email": address, "password": _PASSWORD})
        assert login.status_code == 200, login.text
        token = login.json()["access_token"]
        headers = {"Authorization": f"Bearer {token}"}
        http.cookies.clear()
        unrelated = await http.post("/api/auth/login-json", json={"email": outside_address, "password": _PASSWORD})
        assert unrelated.status_code == 200, unrelated.text
        subscribed = ("task.update", "task.delete", "goal.update")
        observer = await stack.enter_async_context(_client(subscribed).connect(
            endpoint, {"token": token, "events": list(subscribed)}, ["polling", "websocket"],
        ))
        neighbor = await stack.enter_async_context(_client(subscribed).connect(
            endpoint, {"token": unrelated.json()["access_token"], "events": list(subscribed)}, ["polling", "websocket"],
        ))
        async with committed_database.begin() as locker:
            await locker.execute(select(Goal.id).where(Goal.id == goal_id).with_for_update())
            assert (await http.delete(f"/api/tasks/{target_id}", headers=headers)).status_code == 409
        await observer.expect_no_event()
        await neighbor.expect_no_event()
        async with committed_database() as db:
            original = await db.get(Task, target_id)
            original_attempt = await db.get(TaskAttempt, attempt_id)
            assert original is not None and original.status == TaskStatus.EXEC and original.lease_token == lease
            assert original_attempt is not None and original_attempt.status == "CLAIMED"

        archive = await http.delete(f"/api/tasks/{target_id}", headers=headers)
        assert archive.status_code == 204, archive.text
        notices = [await asyncio.wait_for(observer.events.get(), 4) for _ in range(10)]
        deleted = [payload["data"] for event, payload in notices if event == "task.delete"]
        assert deleted == [{"id": str(id), "agent_id": agent_id} for id in (child_id, retained_id, target_id)]
        updates = {payload["data"]["id"]: payload["data"] for event, payload in notices if event == "task.update"}
        assert set(updates) == {str(id) for id in (target_id, child_id, retained_id, awaited_id, waiting_id, standing_id)}
        assert updates[str(target_id)]["status"] == "ERROR" and updates[str(target_id)]["deleted_by"] is None
        assert updates[str(retained_id)]["status"] == "SUCCESS"
        assert all(notice[0] == "task.update" for notice in [n for n in notices if n[0].startswith("task.")][:6])
        assert (await http.delete(f"/api/tasks/{target_id}", headers=headers)).status_code == 404
        await observer.expect_no_event()
        await neighbor.expect_no_event()
        projected = await http.get(f"/api/goals/{goal_id}", headers=headers)
        assert projected.status_code == 200, projected.text
        assert projected.json()["status"] == "ACTIVE"
        public = projected.json()
        public.pop("category_id")
        assert [payload["data"] for event, payload in notices if event == "goal.update"] == [public]

    async with committed_database() as db:
        rows = {task.id: task for task in await db.scalars(select(Task).where(Task.id.in_(
            (target_id, child_id, retained_id, standing_id, waiting_id, awaited_id),
        )).execution_options(include_historized=True))}
        stopped, queued, historical = rows[target_id], rows[child_id], rows[retained_id]
        assert stopped.status == queued.status == TaskStatus.ERROR and stopped.lease_token is None
        assert not stopped.cancel_requested and stopped.next_attempt_at is None and stopped.lease_owner is None
        assert stopped.last_error == stopped.feedback == "Tâche terminée de force par un utilisateur."
        assert stopped.data["durable"] == "keep" and "retention_reasons" not in stopped.data
        assert not queued.paused and queued.data == {"keep": 42}
        assert historical.status == TaskStatus.SUCCESS and historical.feedback == "Synthetic completed output"
        assert all(task.deleted_by == owner_id and task.deleted_at is not None for task in (stopped, queued, historical))
        ended = await db.get(TaskAttempt, attempt_id)
        assert ended is not None and ended.status == "CANCELLED" and ended.finished_at is not None and not ended.retryable
        assert ended.data["force_terminated"] is True and ended.data["agent_run"]["request_run_id"] == str(run)
        solved = await db.get(GoalCycle, cycle_id)
        assert solved is not None and solved.status == GoalCycleStatus.DECIDED and solved.verdict == GoalVerdict.CONTINUE
        assert solved.lease_token is None and solved.task_cost == 0.25 and solved.judge_cost == 0.125
        assert solved.progress_changed is False and solved.evidence == [] and solved.continuation_context is None
        revised = await db.get(Goal, goal_id)
        assert revised is not None and revised.next_cycle_at == solved.task_finished_at + timedelta(seconds=300)
        assert revised.last_error is None and revised.manual_run_requested_at is None and revised.pause_reason is None
        triggers = list(await db.scalars(select(GoalCycleTrigger).where(GoalCycleTrigger.source_cycle_id == cycle_id)))
        assert [trigger.goal_id for trigger in triggers] == [downstream_id]
        jobs = (await db.execute(text("SELECT payload FROM public.memory_automation_jobs WHERE kind='source_projection' "
                                      "AND payload->>'source_id' = :id"), {"id": str(goal_id)})).scalars().all()
        assert jobs == [{"source_kind": "goal", "source_id": str(goal_id), "action": "upsert"}]
        assert rows[standing_id].status == TaskStatus.PLAN and not rows[standing_id].paused
        assert rows[standing_id].data == {"durable": "keep"}
        assert rows[awaited_id].status == TaskStatus.ERROR and rows[awaited_id].data["resolved_by_task_id"] == str(target_id)
        assert rows[awaited_id].data["fanned_in"] is True and not rows[waiting_id].paused
        assert str(awaited_id) in rows[waiting_id].data["collab_context"] and rows[waiting_id].data["collab_rounds"] == 1
