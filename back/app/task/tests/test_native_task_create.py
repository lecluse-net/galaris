"""Use the browser's real Task-create entry points against standalone Rust."""

import asyncio
from contextlib import AsyncExitStack
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import delete, func, select, text

from app.agent import Agent, Title
from app.document import Document
from app.goal.models import Goal
from app.task.models import Task, TaskStatus
from app.topic.models import Topic
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.socket.tests.socket_wire import Client
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user import create_access_token
from core.user.models import User
from tests.authorization_fixtures import grant_privileges
from tests.native_storage import native_storage_mounts as native_storage_mounts

EVENT = "task.create"
LISTENER = "socket_task_listener"
CHANNEL = "galaris_task_created"
PROFILE = {"X-Editorial-Profile-Version": "1"}


def task_client() -> Client:
    client = Client()
    client.socket.on(EVENT, lambda payload: client.events.put_nowait((EVENT, payload)))
    return client


def token(user: User, role_id: int | None = None) -> str:
    return create_access_token({
        "sub": user.email, "user_id": user.id, "auth_version": user.auth_version, "role_id": role_id,
    })


@pytest.mark.asyncio
@pytest.mark.usefixtures("native_storage_mounts")
async def test_native_task_admission_preserves_editorial_lineage_and_live_committed_audience() -> None:
    async with get_db_session() as db:
        owner = User(email="native-task-author@example.test", is_active=True, hashed_password="unused", language="fr")
        outsider = User(email="native-task-outsider@example.test", is_active=True, hashed_password="unused")
        title = Title(label="Synthetic Task creator Agent", gender="M")
        topic = Topic(id=uuid4(), title="Synthetic topic of record")
        db.add_all([owner, outsider, title, topic])
        await db.flush()
        await grant_privileges(db, owner.id, "TASK_EDIT")
        await grant_privileges(db, outsider.id, "TASK_EDIT")
        writer_role = (await db.scalars(select(Assignment.role_id).where(Assignment.user_id == owner.id))).one()
        read_grant = (await db.scalars(select(Privilege).where(Privilege.code == "TASK_ACCESS"))).one()
        read_role = Role(code="synthetic-task-creator-read", privileges=[read_grant])
        local = Agent(code="native-task-managed", first_name="Synthetic", last_name="Managed",
                      title_id=title.id, user_id=owner.id)
        remote = Agent(code="native-task-foreign", first_name="Synthetic", last_name="Unrelated",
                       title_id=title.id, user_id=outsider.id)
        db.add_all([read_role, local, remote])
        await db.flush()
        read_assignment = Assignment(user_id=owner.id, role_id=read_role.id)
        doc = Document(
            id=uuid4(), title="Synthetic Goal tracking", owner_agent_id=remote.id, provider_code="native",
            resource_id="", content="<p>Synthetic tracking</p>", content_hash="0" * 64, content_profile_version=1,
        )
        db.add_all([read_assignment, doc])
        await db.flush()
        foreign_goal = Goal(id=uuid4(), agent_id=remote.id, title="Synthetic unrelated Goal",
                            description="<p>Synthetic external goal</p>", tracking_document_id=doc.id)
        foreign_task = Task(id=uuid4(), agent_id=remote.id, label="Synthetic invisible origin",
                            status=TaskStatus.CREATE, paused=True)
        db.add_all([foreign_goal, foreign_task])
        await db.commit()
        owner_id, local_id, remote_id, topic_id = owner.id, local.id, remote.id, str(topic.id)
        grant_id, foreign_goal_id, foreign_task_id = read_assignment.id, str(foreign_goal.id), str(foreign_task.id)
        author_token, reader_token, outsider_token = token(owner, writer_role), token(owner, read_role.id), token(outsider)

    sample = {"label": "Synthetic Task submitted from the form", "agent_id": local_id, "paused": True}
    objective = "<p>A <b>synthetic</b> demand for memory://17/record</p>"
    canonical = "<p>A <strong>synthetic</strong> demand for memory://17/record</p>"
    label_prefix = "Synthetic Task submitted from the form"
    async with mounted_socket() as (_, endpoint), AsyncExitStack() as stack:
        await expect_listener(endpoint, LISTENER)
        async def open_socket(access: str) -> Client:
            return await stack.enter_async_context(task_client().connect(
                endpoint, {"token": access, "events": [EVENT]}, ["polling", "websocket"],
            ))

        writer, reader, unrelated = [await open_socket(access) for access in (author_token, reader_token, outsider_token)]
        http = await stack.enter_async_context(httpx.AsyncClient(
            base_url=endpoint, timeout=5, trust_env=False, headers={"Authorization": f"Bearer {author_token}"},
        ))

        async def submit(payload: dict[str, object], status: int = 201, headers: dict[str, str] = PROFILE) -> httpx.Response:
            response = await http.post("/api/tasks", headers=headers, json=payload)
            assert response.status_code == status, response.text
            return response

        async def expect_created(client: Client, created: object) -> None:
            assert await asyncio.wait_for(client.events.get(), 3) == (EVENT, {"data": created})

        missing_profile = await submit({**sample, "objective": None}, 409, {})
        assert "Editorial HTML profile 1" in missing_profile.json()["detail"]
        await submit({**sample, "objective": "<script>unsafe</script>"}, 422)
        await submit({**sample, "auto_approve": True}, 422)
        await submit({**sample, "messages": [{"sender_is_ai": {"not": "a boolean"}}]}, 422)
        assert (await http.post("/api/tasks", headers={"Authorization": f"Bearer {reader_token}"}, json=sample)).status_code == 403
        denied = await submit({**sample, "agent_id": remote_id}, 404)
        for field, outside in (
            ("requester_agent_id", remote_id),
            ("parent_id", foreign_task_id),
            ("source_task_id", foreign_task_id),
            ("goal_id", foreign_goal_id),
        ):
            assert (await submit({**sample, field: outside}, 404)).json() == denied.json()
        await writer.expect_no_event()
        await reader.expect_no_event()
        async with get_db_session() as db:
            assert await db.scalar(select(func.count(Task.id)).where(Task.label == label_prefix)) == 0

        root = (await submit({
            **sample, "objective": objective, "topic_id": topic_id, "reasoning_effort_override": "minimal",
            "data": {"language": "en", "_original_demand": "forged", "execution_scope": {"forged": True},
                     "scope_preflights": ["forged"], "objective_blocker": "forged", "calendar_trigger_id": "parent-fixture"},
        })).json()
        assert root["objective"] == canonical and root["objective_media_type"] == "text/html"
        assert (root["content_profile"], root["content_profile_version"], root["revision"]) == ("rich-text", 1, 1)
        assert root["paused"] and root["status"] == "CREATE" and root["topic_id"] == topic_id
        assert root["created_by"] == root["updated_by"] == root["requester_user_id"] == owner_id
        assert root["data"]["language"] == "fr" and root["data"]["pause_reasons"] == ["user"]
        assert root["data"]["_original_demand"] == canonical and root["reasoning_effort_override"] == "low"
        assert "objective_blocker" not in root["data"] and "scope_preflights" not in root["data"]
        scope = root["data"]["execution_scope"]
        assert scope["source_task_id"] == scope["delivery_owner_task_id"] == root["id"]
        assert scope["requirements"][0]["instruction"] == canonical
        assert [grant["target"] for grant in scope["grants"]] == ["memory://17/record"]
        await expect_created(writer, root)
        await expect_created(reader, root)
        await unrelated.expect_no_event()
        assert (await http.get(f"/api/tasks/{root['id']}")).json() == root
        assert (await http.get("/api/tasks", params={"agent_id": local_id})).json() == [root]

        async with get_db_session() as db:
            # Use an existing accessible id so an escaping transaction would
            # visibly emit an otherwise valid second creation event.
            await db.execute(text("SELECT pg_notify(:channel, :id)"), {"channel": CHANNEL, "id": root["id"]})
            await writer.expect_no_event()
            await db.rollback()
        await writer.expect_no_event()
        await reader.expect_no_event()

        source = (await submit({
            **sample, "label": "Synthetic causal source", "reasoning_effort_override": "high",
            "data": {"calendar_trigger_id": "source-fixture"}, "objective": "<p>Synthetic different scope</p>",
        })).json()
        await expect_created(writer, source)
        await expect_created(reader, source)
        async with get_db_session() as db:
            await db.execute(delete(Assignment).where(Assignment.id == grant_id))
        child = (await submit({
            **sample, "label": "Synthetic delegated child", "parent_id": root["id"], "source_task_id": source["id"],
            "requester_agent_id": local_id, "objective": "<p>Continue the synthetic demand</p>",
        })).json()
        assert child["parent_id"] == root["id"] and child["source_task_id"] == source["id"]
        assert child["topic_id"] == topic_id and child["requester_agent_id"] == local_id
        assert child["data"]["execution_scope"] == scope
        assert child["data"]["calendar_trigger_id"] == "source-fixture" and child["reasoning_effort_override"] == "high"
        await expect_created(writer, child)
        await reader.expect_no_event()
        await unrelated.expect_no_event()
        assert reader.socket.connected
        async with get_db_session() as db:
            stored = await db.get(Task, UUID(child["id"]))
            assert stored is not None and stored.requester_user_id == owner_id
            stopped = await db.scalar(text("""
                SELECT pg_terminate_backend(pid) FROM pg_stat_activity
                WHERE application_name = 'galaris-postgres-listen'
                AND datname = current_database() AND query LIKE '%galaris_task_created%'
            """))
        assert stopped is True
        await expect_listener(endpoint, LISTENER, healthy=False)
        missed = (await submit({**sample, "label": "Synthetic listener gap"})).json()
        await expect_listener(endpoint, LISTENER, restarts=1)
        await writer.expect_no_event()
        assert (await http.get(f"/api/tasks/{missed['id']}")).json() == missed
        fresh = (await submit({**sample, "label": "Synthetic after listener reconnect"})).json()
        await expect_created(writer, fresh)
        await writer.expect_no_event()
