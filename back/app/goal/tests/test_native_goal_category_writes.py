"""Verify the assembled classified Goal journey against the incumbent HTTP API."""

import asyncio
from collections.abc import AsyncIterator
from contextlib import AsyncExitStack, asynccontextmanager
from datetime import datetime, timezone
from typing import Any
from unittest.mock import AsyncMock
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import delete, select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.document import Document
from app.goal.models import Goal, GoalCategory
from app.memory.models import MemoryAutomationJob
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.socket.tests.socket_wire import Client
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user.models import User
from core.user.user_service import encrypt_password


_PATH = "/api/goals/categories"
_PASSWORD = "Synthetic Goal category journey password 73"
_CONTENTS = "<p>A synthetic objective retained when it loses its classification.</p>"
_ARCHIVED = datetime(2026, 1, 15, 10, 30, tzinfo=timezone.utc)


async def _accounts(db: AsyncSession) -> tuple[User, User, User, int]:
    codes = {"GOAL_EDIT", "GOAL_ACCESS", "AGENT_MANAGE_ALL"}
    rights = {row.code: row for row in await db.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
    assert set(rights) == codes
    assignments = (
        ("edit", ["GOAL_EDIT"]),
        ("global", ["GOAL_EDIT", "AGENT_MANAGE_ALL"]),
        ("read", ["GOAL_ACCESS"]),
    )
    hashed = encrypt_password(_PASSWORD)
    accounts = []
    roles = []
    for kind, allowed in assignments:
        accounts.append(User(email=f"goal-category-{kind}@example.com", is_active=True, hashed_password=hashed))
        roles.append(Role(code=f"synthetic-category-{kind}", privileges=[rights[code] for code in allowed]))
    db.add_all([*accounts, *roles])
    await db.flush()
    db.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True)
                for user, role in zip(accounts, roles, strict=True)])
    return accounts[0], accounts[1], accounts[2], roles[0].id


async def _login(client: httpx.AsyncClient, user: User) -> dict[str, str]:
    client.cookies.clear()
    response = await client.post("/api/auth/login-json", json={"email": user.email, "password": _PASSWORD})
    assert response.status_code == 200, response.text
    client.cookies.clear()
    return {"Authorization": f"Bearer {response.json()['access_token']}"}


@asynccontextmanager
async def _legacy_http(monkeypatch: pytest.MonkeyPatch, database: async_sessionmaker[AsyncSession]) -> AsyncIterator[httpx.AsyncClient]:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", database)
    async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                                 base_url="http://localhost") as client:
        yield client


@pytest.mark.asyncio
async def test_native_goal_category_catalogue_matches_old_permissions_validation_and_audit(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    async with committed_database.begin() as writer:
        owner, manager, reader, role_id = await _accounts(writer)

    async with _standalone(settings.POSTGRES_DB) as native, _legacy_http(monkeypatch, committed_database) as legacy:
        editor, global_manager, read_only = [await _login(native, user) for user in (owner, manager, reader)]

        async def same(
            method: str, url: str, *, status: int, headers: dict[str, str] | None = None,
            json: dict[str, object] | None = None, content: bytes | None = None,
        ) -> Any:
            expected = await legacy.request(method, url, headers=headers, json=json, content=content)
            actual = await native.request(method, url, headers=headers, json=json, content=content)
            assert expected.status_code == actual.status_code == status, (expected.text, actual.text)
            assert actual.json() == expected.json()
            return actual.json()

        await same("GET", _PATH, status=401)
        assert await same("GET", _PATH, status=200, headers=read_only) == []
        await same("POST", _PATH, status=403, headers=read_only, json={"label": "Not granted"})
        for invalid in (
            {}, {"label": "  "}, {"label": "x" * 201}, {"label": 17},
            {"label": "Valid", "hidden": "Extra"}, {"label": ["Synthetic submitted secret"]},
        ):
            error = await same("POST", _PATH, status=422, headers=editor, json=invalid)
            assert "Synthetic submitted secret" not in repr(error)
        await same("DELETE", f"{_PATH}/not-an-id", status=422, headers=editor)
        await same("PUT", f"{_PATH}/0", status=404, headers=editor, json={"label": "Absent"})
        await same("POST", _PATH, status=422, headers={**editor, "Content-Type": "application/json"}, content=b'{"label":')

        rows = []
        for client, value in ((legacy, "zeta"), (native, "  alpha  "), (native, "Zeta"), (native, "alpha"),
                              (native, "\u2003" + "é" * 200 + "\u2003")):
            response = await client.post(_PATH, headers=editor, json={"label": value})
            assert response.status_code == 201, response.text
            row = response.json()
            assert row["created_by"] == row["updated_by"] == owner.id
            assert row["label"] == value.strip() and row["updated_at"] is None
            assert datetime.fromisoformat(row["created_at"]).utcoffset() is not None
            rows.append(row)
        listed = await same("GET", _PATH, status=200, headers=editor)
        assert [row for row in listed if row["label"] == "alpha"] == [rows[1], rows[3]]
        assert [row["label"].lower() for row in listed if row != rows[4]] == ["alpha", "alpha", "zeta", "zeta"]
        assert rows[4] in listed
        assert await same("GET", _PATH, status=200, headers=global_manager) == []
        target = f"{_PATH}/{rows[1]['id']}"
        await same("DELETE", target, status=404, headers=global_manager)
        await same("PUT", target, status=404, headers=global_manager, json={"label": "Not owned"})
        assert await same("PUT", target, status=200, headers=editor, json={"label": "alpha"}) == rows[1]
        renamed = await native.put(target, headers=editor, json={"label": "Renamed"})
        assert renamed.status_code == 200, renamed.text
        assert renamed.json()["updated_by"] == owner.id and renamed.json()["updated_at"] is not None
        assert renamed.json() in await same("GET", _PATH, status=200, headers=editor)

        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(RolePrivilege.role_id == role_id))
        await same("POST", _PATH, status=403, headers=editor, json={"label": "Revoked"})
        assert await same("GET", _PATH, status=200, headers=global_manager) == []


@pytest.mark.asyncio
@pytest.mark.parametrize("use_native", [False, True], ids=["incumbent", "native"])
async def test_goal_category_delete_unlinks_preserves_history_rolls_back_and_notifies_only_after_commit(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch, use_native: bool,
) -> None:
    async with committed_database.begin() as writer:
        owner, manager, _, _ = await _accounts(writer)
        title = Title(label="Synthetic category projection", gender="N")
        writer.add(title)
        await writer.flush()
        agent = Agent(user_id=owner.id, title_id=title.id, code="synthetic-category-projection",
                      first_name="Synthetic", last_name="Goal keeper")
        writer.add(agent)
        await writer.flush()
        agent_id = agent.id

    async with (
        AsyncExitStack() as peers,
        mounted_socket() as (_, endpoint),
        httpx.AsyncClient(base_url=endpoint, timeout=5, trust_env=False) as native,
        _legacy_http(monkeypatch, committed_database) as legacy,
    ):
        client = native if use_native else legacy
        editor, global_manager = [await _login(native, user) for user in (owner, manager)]
        response = await client.post(_PATH, headers=editor, json={"label": "Classifier to remove"})
        assert response.status_code == 201, response.text
        category_id = response.json()["id"]
        path = f"{_PATH}/{category_id}"
        updated = await client.put(path, headers=editor, json={"label": "Renamed before removal"})
        assert updated.status_code == 200, updated.text
        category_updated_at = datetime.fromisoformat(updated.json()["updated_at"])
        goal_ids = (uuid4(), uuid4())
        document_ids = (uuid4(), uuid4())

        async with committed_database.begin() as writer:
            writer.add_all([
                Document(id=document_id, title="Synthetic tracking preserved", owner_agent_id=agent_id,
                         provider_code="native", resource_id=uuid4().hex, content=_CONTENTS,
                         content_hash="0" * 64, content_profile_version=1, deletion_protected=True,
                         metadata_={"goal_id": str(goal_id), "goal_document_kind": "tracking"})
                for goal_id, document_id in zip(goal_ids, document_ids, strict=True)
            ])
            await writer.flush()
            writer.add_all([
                Goal(id=goal_id, tracking_document_id=document_id, title="Synthetic classified Goal",
                     description=_CONTENTS, agent_id=agent_id, category_id=category_id,
                     deleted_at=archived, deleted_by=owner.id if archived else None)
                for goal_id, document_id, archived in zip(goal_ids, document_ids, (None, _ARCHIVED), strict=True)
            ])
            # One valid existing row cannot be unlinked until the fixture's
            # fault is removed. NOT VALID leaves all originally seeded state.
            await writer.execute(text(
                f"ALTER TABLE goals ADD CONSTRAINT synthetic_category_failure "
                f"CHECK (id <> '{goal_ids[1]}'::uuid OR category_id IS NOT NULL) NOT VALID"
            ))

        emitted = AsyncMock()
        if not use_native:
            from app.goal import goal_service
            monkeypatch.setattr(goal_service.websocket, "emit", emitted)
        await expect_listener(endpoint, "socket_goal_listener")
        event = "goal.update"
        owner_socket = Client()
        owner_socket.socket.on(event, lambda payload: owner_socket.events.put_nowait((event, payload)))
        await peers.enter_async_context(owner_socket.connect(
            endpoint, {"token": editor["Authorization"].split()[1], "events": [event]}, ["websocket"],
        ))

        async def state() -> tuple[GoalCategory, dict[UUID, Goal], list[MemoryAutomationJob]]:
            async with committed_database() as db:
                category = await db.scalar(select(GoalCategory).where(GoalCategory.id == category_id)
                                           .execution_options(include_historized=True))
                goals = {goal.id: goal for goal in await db.scalars(select(Goal).where(Goal.id.in_(goal_ids))
                         .execution_options(include_historized=True))}
                documents = {doc.id: doc for doc in await db.scalars(select(Document).where(Document.id.in_(document_ids)))}
                jobs = list(await db.scalars(select(MemoryAutomationJob).where(
                    MemoryAutomationJob.kind == "source_projection",
                    MemoryAutomationJob.payload["source_id"].as_string().in_([str(value) for value in goal_ids]),
                )))
                assert category is not None
                assert len(goals) == len(documents) == 2
                for goal_id, document_id in zip(goal_ids, document_ids, strict=True):
                    assert goals[goal_id].tracking_document_id == document_id
                    assert documents[document_id].content == _CONTENTS
                assert (goals[goal_ids[1]].deleted_at, goals[goal_ids[1]].deleted_by) == (_ARCHIVED, owner.id)
                return category, goals, jobs

        assert (await client.delete(path, headers=global_manager)).status_code == 404
        failed = await client.delete(path, headers=editor)
        assert failed.status_code == 500, failed.text
        assert failed.text == "Internal Server Error"
        category, goals, jobs = await state()
        assert category.deleted_at is None and category.updated_at == category_updated_at
        assert all(goal.category_id == category_id and goal.revision == 1 for goal in goals.values())
        assert not jobs and not emitted.await_count
        await owner_socket.expect_no_event()
        async with committed_database.begin() as writer:
            await writer.execute(text("ALTER TABLE goals DROP CONSTRAINT synthetic_category_failure"))

        if use_native:
            removals = await asyncio.gather(*(client.delete(path, headers=editor) for _ in range(2)))
            assert sorted(result.status_code for result in removals) == [204, 404], [response.text for response in removals]
            assert next(result for result in removals if result.status_code == 204).content == b""
            name, payload = await asyncio.wait_for(owner_socket.events.get(), timeout=3)
            assert name == event and isinstance(payload, dict)
            data = payload["data"]
            assert isinstance(data, dict) and str(goal_ids[0]) == data["id"] and "category_id" not in data
            await owner_socket.expect_no_event()
        else:
            assert (await client.delete(path, headers=editor)).status_code == 204
            [call] = [item for item in emitted.await_args_list if item.args[0:2] == ("goal", "update")]
            assert call.args[2]["id"] == str(goal_ids[0]) and "category_id" not in call.args[2]
        assert (await client.delete(path, headers=editor)).json() == {"detail": "Goal category not found"}
        assert (await client.get(_PATH, headers=editor)).json() == []
        category, goals, jobs = await state()
        assert category.deleted_at is not None and category.updated_at == category_updated_at
        assert category.deleted_by == category.updated_by == owner.id
        assert all(goal.category_id is None and goal.revision == 2 and goal.updated_by == owner.id
                   and goal.updated_at is not None for goal in goals.values())
        [job] = jobs
        assert job.payload == {"source_kind": "goal", "source_id": str(goal_ids[0]), "action": "upsert"}
