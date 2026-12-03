"""Exercise the Task panel's activity batch across reconnection on PostgreSQL."""

from datetime import datetime, timedelta, timezone
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent
from app.goal.models import Goal
from app.llm.models import LLMCall, LLMCallEvent
from app.task.models import Task, TaskAmendment, TaskAttempt, TaskStatus
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_task_activity_rehydrates_scoped_live_attempts_and_amendment_receipts(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    path = "/api/tasks/activity"
    password = "A synthetic activity behind green hills 70"
    admin_email, reader_email = "native-task-activity-admin@example.com", "native-task-activity-reader@example.com"
    now = datetime.now(timezone.utc)
    base = now - timedelta(minutes=5)
    when = lambda seconds: base + timedelta(seconds=seconds)
    active_id, terminal_id, foreign_id, deleted_id, wait_id, missing_id = (uuid4() for _ in range(6))
    run_id, lease, request_id, attempt_id, old_attempt_id, retained_attempt_id = (uuid4() for _ in range(6))
    authorization = {"request_run_id": str(run_id), "driver_code": "internal", "call_recovery": True,
        "local_interrupt": True, "execution_target": {"metadata": {"streams_ai_messages": False}}}
    marker = "synthetic-secret-outside-the-snapshot"

    def checkpoint(run, name):
        return {"driver_code": "internal", "runtime_run_id": run, "status": "interrupted", "data": {
            "version": 5, "resume_safe": True, "effects": [{"id": "synthetic-record", "status": "completed",
                "effect_policy": "read", "tool_name": "mcp__galaris__" + name, "tool_call_id": "runtime-visible-call",
                "arguments": {"label": "Synthetic", "private-key": marker},
                "result": '{"uri":"document://synthetic","authorization":"' + marker + '"}'},
                {"status": "started", "tool_name": "unfinished-operation"}],
        }}

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(email: str) -> dict[str, str]:
            native.cookies.clear()
            response = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert response.status_code == 200, response.text
            return {"Authorization": f"Bearer {response.json()['access_token']}"}

        async def snapshots(ids, headers):
            body = {"task_ids": [str(identifier) for identifier in ids]}
            rust = await native.post(path, headers=headers, json=body)
            python = await legacy.post(path, headers=headers, json=body)
            assert rust.status_code == python.status_code == 200, (rust.text, python.text)
            assert "Set-Cookie" not in rust.headers and marker not in rust.text
            candidate, expected = rust.json(), python.json()
            left = {item["task_id"]: item for item in candidate}
            right = {item["task_id"]: item for item in expected}
            assert left.keys() == right.keys()
            # Wall-clock totals advance between requests. Compare the observed
            # intervals within a small window, then all other fields exactly.
            for key, item in left.items():
                for counter in ("lifecycle_seconds", "phase_seconds"):
                    def flatten(values, prefix=""):
                        return {name: duration for key, value in values.items() for name, duration in
                                (flatten(value, prefix + key + "/").items() if isinstance(value, dict) else [(prefix + key, value)])}
                    assert flatten(item["startup_timing"].pop(counter)) == pytest.approx(
                        flatten(right[key]["startup_timing"].pop(counter)), abs=2.0)
            assert left == right, (candidate, expected)
            return candidate

        signup = await native.post("/api/auth/register", json={"email": admin_email, "password": password})
        assert signup.status_code == 201, signup.text
        admin_id = signup.json()["id"]
        admin = await login(admin_email)
        async with committed_database.begin() as writer:
            goal = (await writer.scalars(select(Goal).where(Goal.is_weekly_retrospective))).one()
            platform = await writer.get(Agent, goal.agent_id)
            assert platform is not None and platform.user_id == admin_id
            grant = (await writer.scalars(select(Privilege).where(Privilege.code == "TASK_ACCESS"))).one()
            role = Role(code="synthetic-activity-owner", privileges=[grant])
            user = User(email=reader_email, hashed_password=encrypt_password(password), is_active=True, language="fr")
            writer.add_all([role, user])
            await writer.flush()
            agent = Agent(title_id=platform.title_id, user_id=user.id, code="synthetic-activity-local",
                          first_name="Synthetic", last_name="Activity reader")
            assignment = Assignment(user_id=user.id, role_id=role.id, is_default=True)
            writer.add_all([agent, assignment])
            await writer.flush()
            assignment_id = assignment.id
            writer.add_all([
                Task(id=active_id, label="Synthetic running work", agent_id=agent.id, status=TaskStatus.EXEC, lease_token=lease,
                     lease_expires_at=now + timedelta(minutes=5), data={"_agent_run_identity": authorization,
                        "_startup_timing": {"preparation_started_at": when(1).isoformat(), "preparation_finished_at": when(3).isoformat(),
                                             "enqueued_at": when(4).isoformat()},
                        "_original_demand": "<p>Inspect a <strong>synthetic receipt</strong>.</p>", "amendment_count": 1,
                        "delivery_policy": "synthetic-record-only", "execution_scope": {"schema_version":"synthetic/v1","revision":4,
                            "requirements":[{"internal_only": marker}],"grants":[{"internal_only": marker}]},
                        "scope_preflights": [{"decision": "fallback-preflight"}], "working_set": {"resources": [{
                            "resource_type": "delivery_receipt", "role": "delivery", "reference": "document://synthetic",
                            "label": "Synthetic durable receipt", "producer_task_id": str(active_id), "metadata": {"internal_only": marker},
                        }]}}),
                Task(id=terminal_id, label="Synthetic settled work", agent_id=agent.id, status=TaskStatus.ERROR,
                     feedback="MailSubscriptionAccessError: synthetic fallback unavailable"),
                Task(id=foreign_id, label="Synthetic outside scope", agent_id=platform.id),
                Task(id=deleted_id, label="Synthetic deleted work", agent_id=agent.id, deleted_at=now),
            ])
            await writer.flush()
            writer.add(Task(id=wait_id, label="Synthetic live child", parent_id=active_id,
                            agent_id=agent.id, objective="<p>Wait for the synthetic contact.</p>",
                            data={"awaiting_reply": {"kind": "goal_referrer", "peer_display": "Synthetic referrer"}}))
            first = TaskAttempt(id=old_attempt_id, task_id=active_id, attempt_number=1, phase="CREATE", status="SUCCESS",
                     worker_id="synthetic-before", lease_token=uuid4(), started_at=when(8),
                     data={"claimed_at": when(9).isoformat(), "agent_checkpoint": checkpoint("old-runtime", "discarded-tool")})
            retained = TaskAttempt(id=retained_attempt_id, task_id=active_id, attempt_number=2, phase="EXEC", status="RETRY",
                     worker_id="synthetic-retained", lease_token=uuid4(), started_at=when(10),
                     data={"agent_checkpoint": checkpoint("old-runtime", "historic_tool")})
            latest = TaskAttempt(id=attempt_id, task_id=active_id, attempt_number=3, phase="EXEC", worker_id="synthetic-now",
                     lease_token=lease, started_at=when(12), data={
                        "agent_checkpoint": checkpoint("current-runtime", "new_receipt"),
                        "live_activity": {"run_id": str(run_id), "attempt_id": str(attempt_id), "sequence": 6,
                            "last_activity_at": when(14).isoformat(), "result": {"prompt": "", "messages": [{
                                "type":"text","content":"Synthetic visible update","stream_complete":True,"native_session_ref":marker}]}},
                        "runtime_activity": {"run_id":str(run_id), "at":when(15).isoformat()},
                        "call_recovery": {"run_id":str(run_id),"request_id":str(request_id),"version":2,"state":"accepted"},
                        "scope_preflights": [{"sequence": index, "decision":"allow_and_record"} for index in range(23)],
                     })
            call = LLMCall(task_id=active_id, purpose="agent.exec", started_at=when(11), completed_at=when(16), duration=5,
                           fallback_reason="MailSubscriptionAccessError: synthetic switch", status="completed")
            writer.add_all([first, retained, latest, call, TaskAmendment(task_id=active_id, source_kind="synthetic",
                source_id="synthetic-request", idempotency_key="synthetic-amendment", disposition="applied",
                instruction="Synthetic revised instructions", applied_at=when(13))])
            await writer.flush()
            writer.add_all([LLMCallEvent(call_id=call.id, sequence=sequence, created_at=when(at),
                                        payload={"kind":"message","message":{"type":kind,"content":content}})
                            for sequence, at, kind, content in ((1,12,"text"," "), (2,13,"text","Visible synthetic output"))])

        reader = await login(reader_email)
        for headers, status in (({},401),(reader,422)):
            rust = await native.post(path, headers=headers, json={"task_ids":[]})
            python = await legacy.post(path, headers=headers, json={"task_ids":[]})
            assert rust.status_code == python.status_code == status and rust.json() == python.json()
        at_limit = await native.post(path, headers=reader, json={"task_ids":[str(missing_id)]*50})
        assert at_limit.status_code == 200 and at_limit.json() == []
        for browser in (native, legacy):
            assert (await browser.post(path, headers=reader, json={"task_ids":[str(missing_id)]*51})).status_code == 422

        ordered = await snapshots([terminal_id, foreign_id, active_id, active_id, missing_id, deleted_id], reader)
        assert [item["task_id"] for item in ordered] == [str(terminal_id), str(active_id)]
        assert ordered[0]["mail_subscription_routing"] == "blocked"
        visible = ordered[1]
        assert visible["attempt_number"] == 2 and visible["latest_attempt"]["attempt_number"] == 3
        assert visible["operational"]["operational_state"] == "WAITING"
        assert visible["operational"]["waits"][0]["kind"] == "HUMAN_REPLY"
        assert visible["mail_subscription_routing"] == "fallback" and not visible["streams_ai_messages"]
        assert datetime.fromisoformat(visible["last_activity_at"]) == when(15)
        assert visible["call_recovery_supported"] and visible["call_recovery"]["request_id"] == str(request_id)
        assert visible["startup_timing"]["execution_timing"]["first_output_seconds"] == 2.0
        assert visible["startup_timing"]["queue_wait_upper_bound_seconds"] == 5.0
        assert [item["attempt_id"] for item in visible["amended_tool_history"]] == [str(retained_attempt_id),str(attempt_id)]
        assert [item["message"]["tool_name"] for item in visible["amended_tool_history"]] == ["historic_tool","new_receipt"]
        assert visible["scope_preflights"][0]["sequence"] == 3 and visible["resources"][0]["type"] == "delivery_receipt"
        assert len(await snapshots([foreign_id], admin)) == 1

        async with committed_database.begin() as writer:
            task = await writer.get(Task, active_id)
            attempt = await writer.get(TaskAttempt, attempt_id)
            assert task and attempt and task.lease_token == lease and task.revision == 1
            task.lease_expires_at = base
            saved = dict(attempt.data or {})
            saved["live_activity"] = {**saved["live_activity"],"run_id":str(uuid4())}
            saved["runtime_activity"] = {**saved["runtime_activity"],"run_id":str(uuid4())}
            attempt.data = saved
        reopened, = await snapshots([active_id], reader)
        assert reopened["live"] is None and not reopened["call_recovery_supported"]
        assert datetime.fromisoformat(reopened["last_activity_at"]) == when(12)
        async with committed_database.begin() as writer:
            assignment = await writer.get(Assignment, assignment_id)
            assert assignment is not None
            assignment.deleted_at = now
        for browser in (native, legacy):
            denied = await browser.post(path, headers=reader, json={"task_ids":[str(active_id)]})
            assert denied.status_code == 403
