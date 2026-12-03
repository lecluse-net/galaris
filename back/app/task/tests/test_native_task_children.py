"""Read the real Task panel's child lists with current management scope."""

from datetime import datetime, timedelta, timezone
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.task.models import Task, TaskStatus
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params, runtime_settings
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_task_children_preserve_both_projections_and_live_parent_child_scope(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "fr")
    email = "synthetic-native-child-manager@example.com"
    password = "Synthetic-task-children-password-923"
    stamp = datetime(2026, 4, 2, 9, 0, 0, 123456, tzinfo=timezone.utc)
    parent_id, foreign_parent_id, missing_id, unassigned_parent_id, archived_parent_id = (uuid4() for _ in range(5))
    ordered = [UUID(int=index) for index in range(1, 7)]
    blocked_id, skipped_id, foreign_id, retired_agent_id, stale_task_id, unassigned_id = ordered
    checkpoint = "synthetic excluded Task checkpoint. " * 20_000
    synthetic_secret = "synthetic-tool-payload-123"
    details = {
        "plan_step": 2, "pause_reasons": ["user"], "awaiting_reply": {"peer_display": "Synthetic peer"},
        "resolves_await": str(uuid4()), "objective_blocker": "Synthetic blocker",
    }
    async with committed_database.begin() as writer:
        grants = {item.code: item for item in await writer.scalars(select(Privilege).where(
            Privilege.code.in_(["TASK_ACCESS", "AGENT_MANAGE_ALL"]),
        ))}
        local = Role(code="synthetic-child-local-role", privileges=[grants["TASK_ACCESS"]])
        global_role = Role(code="synthetic-child-global-role", privileges=list(grants.values()))
        owner = User(email=email, hashed_password=encrypt_password(password), is_active=True, language="fr")
        outsider = User(email="synthetic-native-child-neighbor@example.com", hashed_password="unused", is_active=True)
        title = Title(label="Synthetic Task title", gender="F")
        writer.add_all([local, global_role, owner, outsider, title])
        await writer.flush()
        global_assignment = Assignment(user_id=owner.id, role_id=global_role.id)
        writer.add_all([Assignment(user_id=owner.id, role_id=local.id, is_default=True), global_assignment])
        local_agent, sibling, foreign, retired_agent = [
            Agent(title_id=title.id, user_id=user_id, code=f"synthetic-child-worker-{index}",
                  first_name="Synthetic", last_name=f"Worker {index}", deleted_at=deleted_at)
            for index, (user_id, deleted_at) in enumerate(((owner.id, None), (owner.id, None),
                                                           (outsider.id, None), (owner.id, stamp)))
        ]
        writer.add_all([local_agent, sibling, foreign, retired_agent])
        await writer.flush()
        writer.add_all([
            Task(id=parent_id, agent_id=local_agent.id, label="Synthetic root"),
            Task(id=foreign_parent_id, agent_id=foreign.id, label="Synthetic foreign parent"),
            Task(id=unassigned_parent_id, label="Synthetic unassigned parent"),
            Task(id=archived_parent_id, agent_id=local_agent.id, label="Synthetic archived parent", deleted_at=stamp),
        ])
        await writer.flush()
        writer.add_all([
            Task(id=skipped_id, parent_id=parent_id, agent_id=sibling.id, label="Synthetic skipped",
                 status=TaskStatus.ERROR, data={"plan_skipped": True}, created_at=stamp),
            Task(id=blocked_id, parent_id=parent_id, agent_id=local_agent.id, label="Synthetic delegated",
                 status=TaskStatus.SUCCESS, data={**details, "_agent_run_checkpoint": checkpoint},
                 objective="<p>Synthetic child objective</p>", paused=True, cost=0.25, created_at=stamp, updated_at=stamp,
                 execution_result={"messages": [{"tool_result": {"api_token": synthetic_secret}}]}),
            Task(id=foreign_id, parent_id=parent_id, agent_id=foreign.id, label="Synthetic foreign child", created_at=stamp),
            Task(id=retired_agent_id, parent_id=parent_id, agent_id=retired_agent.id, label="Synthetic historical worker child",
                 created_at=stamp + timedelta(seconds=1)),
            Task(id=stale_task_id, parent_id=parent_id, agent_id=sibling.id, label="Synthetic archived child", deleted_at=stamp),
            Task(id=unassigned_id, parent_id=parent_id, label="Synthetic unassigned child"),
            Task(source_task_id=parent_id, agent_id=local_agent.id, label="Synthetic causal link only"),
            Task(parent_id=archived_parent_id, agent_id=local_agent.id, label="Synthetic child under archived parent"),
        ])
        await writer.merge(Param(name=Params.DEFAULT_LANGUAGE, value="fr"))
        global_role_id, global_assignment_id, sibling_agent_id, outsider_id = global_role.id, global_assignment.id, sibling.id, outsider.id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        login = await native.post("/api/auth/login-json", json={"email": email, "password": password})
        assert login.status_code == 200
        local_auth = {"Authorization": f"Bearer {login.json()['access_token']}"}
        switch = await legacy.post("/api/authorize/switch-role", headers=local_auth, json={"role_id": global_role_id})
        assert switch.status_code == 200
        global_auth = {"Authorization": f"Bearer {switch.json()['access_token']}"}

        async def compared(identity: UUID | str, query: str, expected: int, headers: dict[str, str] | None = None):
            path = f"/api/tasks/{identity}/children{query}"
            rust = await native.get(path, headers=headers)
            python = await legacy.get(path, headers=headers)
            assert rust.status_code == python.status_code == expected
            if expected == 422:
                # The Rust HTTP layer keeps UUID diagnostics generic rather
                # than repeating the parser's character or offset details.
                actual_errors, legacy_errors = rust.json()["detail"], python.json()["detail"]
                assert [(error["loc"], error["type"]) for error in actual_errors] == [
                    (error["loc"], error["type"]) for error in legacy_errors
                ]
                assert actual_errors[1] == legacy_errors[1]
            else:
                assert rust.json() == python.json()
            assert rust.headers.get("WWW-Authenticate") == python.headers.get("WWW-Authenticate")
            assert "Set-Cookie" not in rust.headers and synthetic_secret not in rust.text
            return rust.json()

        await compared("not-a-uuid", "?summary=not-a-bool", 401)
        denied = await compared("not-a-uuid", "?summary=not-a-bool", 422, local_auth)
        assert [error["loc"] for error in denied["detail"]] == [["path", "task_id"], ["query", "summary"]]
        nearby = await compared(parent_id, "?summary=false&summary=YES", 200, local_auth)
        assert [item["id"] for item in nearby] == [str(blocked_id), str(skipped_id)]
        blocked, skipped = nearby
        assert set(blocked) == {"id", "revision", "label", "objective", "status", "paused", "cost", "updated_at", "data", "outcome"}
        assert (blocked["outcome"], skipped["outcome"]) == ("BLOCKED", "SKIPPED")
        assert blocked["data"] == {**details, "plan_skipped": None}
        assert blocked["paused"] and blocked["cost"] == 0.25 and blocked["updated_at"] == "2026-04-02T09:00:00.123456Z"
        full = await compared(parent_id, "", 200, local_auth)
        assert [row["id"] for row in full] == [str(blocked_id), str(skipped_id)]
        assert full[0]["data"]["_agent_run_checkpoint"] == checkpoint
        assert full[0]["execution_result"]["messages"][0]["tool_result"]["api_token"] == "[REDACTED]"
        assert await compared(parent_id.hex, "?summary=1", 200, local_auth) == nearby
        all_visible = await compared(parent_id, "?summary=true", 200, global_auth)
        assert [item["id"] for item in all_visible] == [str(blocked_id), str(skipped_id), str(foreign_id), str(retired_agent_id)]

        for query in ("", "?summary=true"):
            assert await compared(skipped_id, query, 200, local_auth) == []
            assert await compared(foreign_parent_id, query, 200, global_auth) == []
            absent = await compared(missing_id, query, 404, local_auth)
            assert await compared(foreign_parent_id, query, 404, local_auth) == absent
            for invisible in (archived_parent_id, unassigned_parent_id):
                assert await compared(invisible, query, 404, global_auth) == absent

        async with committed_database.begin() as writer:
            sibling = await writer.get(Agent, sibling_agent_id)
            assert sibling is not None
            sibling.user_id = outsider_id
            await writer.execute(delete(Assignment).where(Assignment.id == global_assignment_id))
        assert [item["id"] for item in await compared(parent_id, "?summary=true", 200, local_auth)] == [str(blocked_id)]
        await compared(parent_id, "?summary=true", 403, global_auth)
