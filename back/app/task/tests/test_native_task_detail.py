"""Exercise the Task panel and its fallback snapshot through the Rust listener."""

from datetime import datetime, timezone
from typing import Any
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent
from app.goal.models import Goal
from app.task.models import Task, TaskStatus
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_task_panel_and_full_snapshot_preserve_legacy_history_with_live_scope(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "A synthetic detail over summer hills 70"
    admin_email, managed_email = "native-task-detail-admin@example.com", "native-task-detail-reader@example.com"
    stamp = datetime(2026, 5, 6, 11, 12, 31, 123456, tzinfo=timezone.utc)
    foreign_id, local_id, unassigned_id, retired_id, missing_id = (uuid4() for _ in range(5))
    first_attachment, second_attachment, conversation_message = (uuid4() for _ in range(3))
    synthetic_secret = "synthetic-trace-not-for-browser"

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(email: str) -> dict[str, str]:
            native.cookies.clear()
            response = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert response.status_code == 200, response.text
            return {"Authorization": f"Bearer {response.json()['access_token']}"}

        async def same(task_id: UUID, status_code: int, auth: dict[str, str] | None = None) -> dict[str, Any]:
            root = f"/api/tasks/{task_id}"
            bodies = []
            for url in (root, f"{root}/full"):
                rust = await native.get(url, headers=auth)
                python = await legacy.get(url, headers=auth)
                assert rust.status_code == python.status_code == status_code, (rust.text, python.text)
                assert rust.json() == python.json(), (rust.text, python.text)
                assert "Set-Cookie" not in rust.headers and synthetic_secret not in rust.text
                assert rust.headers.get("WWW-Authenticate") == python.headers.get("WWW-Authenticate")
                bodies.append(rust.json())
            assert bodies[0] == bodies[1]
            return bodies[0]

        registered = await native.post("/api/auth/register", json={"email": admin_email, "password": password})
        assert registered.status_code == 201, registered.text
        admin_id = registered.json()["id"]
        admin = await login(admin_email)
        async with committed_database.begin() as writer:
            weekly = (await writer.scalars(select(Goal).where(Goal.is_weekly_retrospective))).one()
            platform = await writer.get(Agent, weekly.agent_id)
            assert platform is not None and platform.user_id == admin_id
            task_read = (await writer.scalars(select(Privilege).where(Privilege.code == "TASK_ACCESS"))).one()
            global_scope = (await writer.scalars(select(Privilege).where(Privilege.code == "AGENT_MANAGE_ALL"))).one()
            allowed = Role(code="synthetic-task-detail-owner", privileges=[task_read])
            other = Role(code="synthetic-task-other-management-role", privileges=[global_scope, task_read])
            user = User(email=managed_email, language="fr", is_active=True, hashed_password=encrypt_password(password))
            writer.add_all([allowed, other, user])
            await writer.flush()
            managed = Agent(title_id=platform.title_id, user_id=user.id, code="synthetic-detail-local-agent",
                            first_name="Synthetic", last_name="Task manager")
            selected = Assignment(user_id=user.id, role_id=allowed.id, is_default=True)
            writer.add_all([managed, selected, Assignment(user_id=user.id, role_id=other.id)])
            await writer.flush()
            owned_agent_id, assignment_id = managed.id, selected.id
            writer.add(Task(id=foreign_id, label="Synthetic foreign parent", agent_id=platform.id,
                            requester_agent_id=owned_agent_id, created_at=stamp, status=TaskStatus.SUCCESS))
            await writer.flush()
            writer.add_all([
                Task(id=local_id, label="Synthetic detail snapshot", agent_id=owned_agent_id, parent_id=foreign_id,
                     created_at=stamp, status=TaskStatus.SUCCESS, goal_id=weekly.id,
                     objective="<p>Inspect <strong>this synthetic document</strong>.</p>",
                     execution_result={"messages": [{"tool_arguments": {"refresh-token": synthetic_secret, "width": 21},
                                                      "tool_result": {"items": [{"note": f"Bearer {synthetic_secret}"}]}}]},
                     messages=[{"id": "historical-message", "local_id": str(conversation_message), "service_code": "kalina",
                                "sender": {"id": "client", "display_name": "Synthetic author"},
                                "room": {"id": "historical room/1", "kind": "group"}, "time": 7,
                                "attachments": [{"local_id": str(first_attachment), "mime_type": "application/pdf", "name": "history.pdf"}]},
                               {"file_ids": [str(second_attachment), str(second_attachment)], "service_code": "messenger",
                                "attachments": [{"id": "old-provider-slip", "uri": "messenger://retired/alias", "name": "legacy.png"}],
                                "text": "Synthetic flat message", "timestamp": 8}]),
                Task(id=unassigned_id, label="Synthetic unassigned Task", created_at=stamp),
                Task(id=retired_id, label="Synthetic retired Task", agent_id=owned_agent_id, deleted_at=stamp, created_at=stamp),
            ])

        managed_auth = await login(managed_email)
        await same(local_id, 401)
        data = await same(local_id, 200, managed_auth)
        assert data["id"] == str(local_id) and data["parent_id"] == str(foreign_id) and "parent" not in data
        assert data["objective"] == "<p>Inspect <strong>this synthetic document</strong>.</p>"
        assert data["content_profile"] == "rich-text" and data["created_at"] == "2026-05-06T11:12:31.123456Z"
        assert data["messages"][0]["messenger_message_id"] == str(conversation_message)
        assert data["messages"][0]["attachments"][0]["uri"] == f"kalina://historical%20room%2F1/{first_attachment}"
        assert data["messages"][1]["file_ids"] == [str(second_attachment)]
        assert data["messages"][1]["attachments"] == [{"id": str(second_attachment), "uri": "", "name": "legacy.png",
                                                        "mime": "", "size": None, "kind": "other"}]
        assert data["execution_result"]["messages"][0] == {"tool_arguments": {"refresh-token": "[REDACTED]", "width": 21},
                                                           "tool_result": {"items": [{"note": "Bearer [REDACTED]"}]}}
        recent = await native.get("/api/tasks/recent", headers=managed_auth, params={"q": "Synthetic detail snapshot"})
        assert recent.status_code == 200 and recent.json()["items"] == [data]
        not_found = await same(missing_id, 404, managed_auth)
        assert await same(foreign_id, 404, managed_auth) == not_found
        assert await same(retired_id, 404, managed_auth) == not_found
        await same(foreign_id, 200, admin)
        await same(unassigned_id, 404, admin)
        for ending in ("", "/full"):
            url = f"/api/tasks/not-a-uuid{ending}"
            invalid = await native.get(url, headers=managed_auth)
            expected = await legacy.get(url, headers=managed_auth)
            assert invalid.status_code == expected.status_code == 422
            for key in ("loc", "type"):
                assert invalid.json()["detail"][0][key] == expected.json()["detail"][0][key]

        async with committed_database.begin() as writer:
            task = await writer.get(Task, local_id)
            assert task is not None
            task.feedback = "Synthetic revision saved while the view reconnected"
        refreshed = await same(local_id, 200, managed_auth)
        assert refreshed["revision"] > data["revision"] and "reconnected" in refreshed["feedback"]
        assert refreshed["messages"] == data["messages"]
        async with committed_database.begin() as writer:
            agent = await writer.get(Agent, owned_agent_id)
            assert agent is not None
            agent.user_id = admin_id
        assert await same(local_id, 404, managed_auth) == not_found
        async with committed_database.begin() as writer:
            assignment = await writer.get(Assignment, assignment_id)
            assert assignment is not None
            assignment.deleted_at = stamp
        await same(local_id, 403, managed_auth)
