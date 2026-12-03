"""Compare the browser's real recent-Task page on FastAPI and the standalone listener."""

from datetime import datetime, timedelta, timezone
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent
from app.goal.models import Goal
from app.task.models import Task, TaskStatus
from app.topic import Topic
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_task_recent_keeps_monitoring_filters_live_scope_and_private_trace_projection(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setenv("TZ", "America/New_York")
    password = "A synthetic Task through granite hills 70"
    admin_email, reader_email = "native-task-admin@example.com", "native-task-reader@example.com"
    path = "/api/tasks/recent"
    start = datetime(2026, 3, 8, tzinfo=timezone.utc)
    file_id = uuid4()
    resolved = uuid4()
    old_message_id = uuid4()
    running_id, paused_id, success_id, error_id, skipped_id, other_id = [UUID(int=index) for index in range(1, 7)]

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(email: str) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert signed.status_code == 200, signed.text
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        async def same(expected: int, headers: dict[str, str] | None = None, *, route: str = path,
                       **filters: str | int) -> httpx.Response:
            rust = await native.get(route, headers=headers, params=filters)
            python = await legacy.get(route, headers=headers, params=filters)
            assert rust.status_code == python.status_code == expected, (rust.text, python.text)
            assert rust.json() == python.json(), (rust.text, python.text)
            assert "Set-Cookie" not in rust.headers
            return rust

        signup = await native.post("/api/auth/register", json={"email": admin_email, "password": password})
        assert signup.status_code == 201, signup.text
        admin_id = signup.json()["id"]
        admin = await login(admin_email)
        async with committed_database.begin() as writer:
            weekly = (await writer.scalars(select(Goal).where(Goal.is_weekly_retrospective))).one()
            platform_agent = await writer.get(Agent, weekly.agent_id)
            assert platform_agent and platform_agent.user_id == admin_id
            task_read = (await writer.scalars(select(Privilege).where(Privilege.code == "TASK_ACCESS"))).one()
            manage_all = (await writer.scalars(select(Privilege).where(Privilege.code == "AGENT_MANAGE_ALL"))).one()
            role = Role(code="synthetic-task-reader", privileges=[task_read])
            other_role = Role(code="synthetic-other-selected-task-role", privileges=[manage_all])
            account = User(email=reader_email, hashed_password=encrypt_password(password), is_active=True, language="fr")
            topic, other_topic = Topic(title="Synthetic monitoring topic"), Topic(title="Synthetic other topic")
            writer.add_all([role, other_role, account, topic, other_topic])
            await writer.flush()
            assigned = Assignment(user_id=account.id, role_id=role.id, is_default=True)
            owner_agent = Agent(user_id=account.id, title_id=platform_agent.title_id, code="synthetic-task-browse-owner",
                                first_name="Synthetic", last_name="ManagedHuman")
            writer.add_all([assigned, Assignment(user_id=account.id, role_id=other_role.id), owner_agent])
            await writer.flush()
            signed_assignment_id = assigned.id
            goal_id, owner_id, platform_id, topic_id = weekly.id, owner_agent.id, platform_agent.id, topic.id
            case = {"agent_id": owner_id, "goal_id": goal_id, "topic_id": topic_id, "label": "Synthetic monitoring"}
            writer.add_all([
                Task(**case, id=running_id, status=TaskStatus.EXEC, created_at=start,
                     objective="<p>Inspect a synthetic status.</p>", feedback="Constellation observation"),
                Task(**case, id=paused_id, status=TaskStatus.PLAN, paused=True, created_at=start,
                     data={"awaiting_reply": {"room_id": "synthetic"}, "resolved_by_task_id": str(resolved)}),
                Task(**case, id=success_id, status=TaskStatus.SUCCESS, created_at=start + timedelta(hours=4),
                     execution_result={"messages": [{"tool_arguments": {"synthetic_password": "synthetic-omitted-secret"},
                                                     "tool_result": {"meta": [{"note": "sent bEaReR synthetic-hidden-token"}],
                                                                     "observations": list(range(80))}}]},
                     messages=[{"local_id": str(old_message_id), "id": "synthetic-message", "service_code": "kalina",
                                "room": {"id": "local room / É", "kind": "group"}, "sender": {"display_name": "Synthetic"},
                                "attachments": [{"local_id": str(file_id), "name": "synthetic.pdf", "mime_type": "application/pdf", "size_bytes": 17}],
                                "unlisted_transport_field": "never-projected"}],
                     data={"objective_blocker": "awaiting evidence"}),
                Task(**case, id=error_id, status=TaskStatus.ERROR, created_at=start + timedelta(hours=23, minutes=59)),
                Task(**case, id=skipped_id, status=TaskStatus.ERROR, created_at=start + timedelta(hours=23, minutes=59),
                     data={"plan_skipped": True}),
                Task(**{**case, "agent_id": platform_id}, id=other_id, requester_agent_id=owner_id,
                     status=TaskStatus.EXEC, created_at=start + timedelta(minutes=45)),
                Task(**{**case, "topic_id": other_topic.id}, status=TaskStatus.EXEC, created_at=start),
                Task(**{**case, "goal_id": None}, status=TaskStatus.ERROR, created_at=start),
                Task(**case, status=TaskStatus.EXEC, created_at=start + timedelta(days=1)),
                Task(**case, status=TaskStatus.EXEC, created_at=start - timedelta(microseconds=1)),
                Task(**case, status=TaskStatus.EXEC, created_at=start, deleted_at=start),
                Task(**{**case, "agent_id": None}, status=TaskStatus.EXEC, created_at=start),
            ])
            writer.add_all([Task(label="Synthetic pagination volume", agent_id=owner_id,
                                 created_at=start + timedelta(seconds=index)) for index in range(52)])
            await writer.flush()
            visible = list(await writer.scalars(select(Task).where(Task.goal_id == goal_id)))
            for index, row in enumerate(sorted(visible, key=lambda row: row.id.int)):
                row.updated_at = (start + timedelta(days=3) if row.id in {running_id, other_id}
                                  else start + timedelta(seconds=index))

        reader = await login(reader_email)
        await same(401, limit=900)
        invalid = await same(422, reader, skip=-1, limit=501, errors_only="ambiguous")
        assert [error["loc"][1] for error in invalid.json()["detail"]] == ["skip", "limit", "errors_only"]
        for filter_key in ("goal_id", "topic_id", "date_from", "date_to"):
            rejected = await native.get(path, headers=reader, params={filter_key: "invalid-synthetic-filter"})
            assert rejected.status_code == 422 and rejected.json()["detail"][0]["loc"] == ["query", filter_key]

        combined = {"q": "monitoring", "date_from": "2026-03-08", "date_to": "2026-03-08",
                    "goal_id": str(goal_id), "topic_id": str(topic_id)}
        filtered = (await same(200, reader, **combined, limit=500)).json()
        expected = [skipped_id, error_id, success_id, paused_id, running_id]
        assert [row["id"] for row in filtered["items"]] == [str(identifier) for identifier in expected]
        summary = {"running": 1, "completed": 1, "paused": 1, "errors": 1}
        assert filtered["total"] == 5 and filtered["summary"] == summary
        second = (await same(200, reader, **combined, skip=2, limit=1)).json()
        assert second == {"total": 5, "summary": summary, "items": [filtered["items"][2]]}
        delivered = second["items"][0]
        assert delivered["outcome"] == "BLOCKED" and filtered["items"][0]["outcome"] == "SKIPPED"
        assert filtered["items"][3]["is_coordination"] and not filtered["items"][3]["execution_expected"]
        assert filtered["items"][3]["resolved_by_task_id"] == str(resolved)
        assert delivered["messages"][0]["attachments"] == [{"id": str(file_id), "name": "synthetic.pdf", "mime": "application/pdf",
            "size": 17, "kind": "other", "uri": f"kalina://local%20room%20%2F%20%C3%89/{file_id}"}]
        assert "unlisted_transport_field" not in delivered["messages"][0]
        payload = delivered["execution_result"]["messages"][0]
        assert payload["tool_arguments"] == {"synthetic_password": "[REDACTED]"}
        assert payload["tool_result"] == {"meta": [{"note": "sent Bearer [REDACTED]"}], "observations": list(range(80))}
        for arguments, total in (({"errors_only": "true"}, 1), ({"paused_only": "true"}, 1), ({"active": "true"}, 1),
                                 ({"active": "false"}, 4), ({"active": "true", "paused_only": "true"}, 0)):
            page = (await same(200, reader, **combined, **arguments)).json()
            assert page["total"] == total and page["summary"] == summary
        search = (await same(200, reader, **{**combined, "q": "ManagedHuman CONSTELLATION"}, agent_id=owner_id)).json()
        assert [row["id"] for row in search["items"]] == [str(running_id)]
        volume = (await same(200, reader, q="synthetic pagination volume")).json()
        assert len(volume["items"]) == 50 and volume["total"] == 52
        assert (await same(200, reader, **combined, agent_id=platform_id)).json()["total"] == 0
        all_tasks = (await same(200, admin, **combined)).json()
        assert str(other_id) in {row["id"] for row in all_tasks["items"]} and all_tasks["total"] == 7
        active_path = "/api/tasks/active"
        await same(401, route=active_path, limit=51)
        await same(422, reader, route=active_path, limit=51)
        active = (await same(200, reader, route=active_path)).json()
        assert active[0]["id"] == str(running_id) and len(active) == 4
        assert {row["status"] for row in active} == {"EXEC"}
        global_active = (await same(200, admin, route=active_path, limit=2)).json()
        assert [row["id"] for row in global_active] == [str(other_id), str(running_id)]
        collection_path = "/api/tasks"
        listing = (await same(200, reader, route=collection_path, goal_id=str(goal_id), agent_id=owner_id)).json()
        assert listing[0]["id"] == str(running_id)
        assert (await same(200, reader, route=collection_path, goal_id=str(goal_id), agent_id=owner_id,
                           skip=1, limit=2)).json() == listing[1:3]
        assert (await same(200, reader, route=collection_path, agent_id=platform_id)).json() == []

        async with committed_database.begin() as writer:
            agent = await writer.get(Agent, owner_id)
            assert agent is not None
            agent.user_id = admin_id
        assert (await same(200, reader, **combined)).json()["total"] == 0
        assert (await same(200, reader, route=active_path)).json() == []
        assert (await same(200, reader, route=collection_path, goal_id=str(goal_id))).json() == []
        async with committed_database.begin() as writer:
            assignment = await writer.get(Assignment, signed_assignment_id)
            assert assignment is not None
            assignment.deleted_at = start
        await same(403, reader)
