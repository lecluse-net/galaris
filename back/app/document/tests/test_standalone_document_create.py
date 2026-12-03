"""Use the browser's real Text creation request and observe its durable receipt."""

import asyncio
from contextlib import AsyncExitStack
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import delete, select, text

from app.agent.models import Agent, Title
from app.document import Document
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.socket.tests.test_socket_document import LISTENER, UPDATE, document_client
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user.models import User
from core.user.user_service import encrypt_password

DOCUMENTS = "/api/documents"
PASSWORD = "Synthetic document creation fixture 63"


@pytest.mark.asyncio
async def test_native_text_creation_keeps_owner_revision_and_event_atomic(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    async with committed_database.begin() as writer:
        names = ("DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ASSIGN_ALL_USERS")
        known = {grant.code: grant for grant in await writer.scalars(select(Privilege).where(Privilege.code.in_(names)))}
        editor = Role(code="synthetic-document-editor", privileges=[known["DOCUMENT_EDIT"]])
        assigner = Role(code="synthetic-document-assigner", privileges=[known[name] for name in names])
        observer = Role(code="synthetic-document-observer", privileges=[known["DOCUMENT_ACCESS"]])
        owner, stranger = [
            User(email=f"synthetic-native-author-{subject}@example.com", display_name=subject, is_active=True,
                 hashed_password=encrypt_password(PASSWORD), language="en")
            for subject in ("owner", "stranger")
        ]
        title = Title(label="Synthetic Text owner", gender="X")
        writer.add_all([owner, stranger, title, editor, assigner, observer])
        await writer.flush()
        writer.add_all([
            Assignment(user_id=owner.id, role_id=editor.id, is_default=True),
            Assignment(user_id=owner.id, role_id=assigner.id),
            Assignment(user_id=stranger.id, role_id=observer.id, is_default=True),
        ])
        own_agent, foreign_agent = [
            Agent(user_id=person.id, title_id=title.id, code=f"synthetic-native-author-{person.id}",
                  first_name="Synthetic", last_name="Editor", agent_driver="internal")
            for person in (owner, stranger)
        ]
        writer.add_all([own_agent, foreign_agent])
        await writer.flush()
        owner_id, other_id, actor_id, other_agent = owner.id, stranger.id, own_agent.id, foreign_agent.id
        editor_id, assigner_id, edit_grant = editor.id, assigner.id, known["DOCUMENT_EDIT"].id
        emails = owner.email, stranger.email

    async def counts():
        async with committed_database() as observer:
            return tuple((await observer.execute(text("""SELECT
                (SELECT count(*) FROM public.documents),
                (SELECT count(*) FROM public.document_revisions),
                (SELECT count(*) FROM public.share_configs),
                (SELECT count(*) FROM public.share_effective_access),
                (SELECT count(*) FROM public.memory_automation_jobs WHERE kind='document_projection')
            """))).one())

    async with AsyncExitStack() as stack:
        _, endpoint = await stack.enter_async_context(mounted_socket())
        native = await stack.enter_async_context(httpx.AsyncClient(base_url=endpoint, timeout=4, trust_env=False))
        legacy = await stack.enter_async_context(httpx.AsyncClient(
            transport=httpx.ASGITransport(app=app), base_url="http://localhost",
        ))

        async def event_from(client):
            event, payload = await asyncio.wait_for(client.events.get(), 3)
            assert event == UPDATE
            return payload["data"]

        async def login(email):
            native.cookies.clear()
            opened = await native.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
            assert opened.status_code == 200, opened.text
            return {"Authorization": f"Bearer {opened.json()['access_token']}"}

        actor, other = [await login(email) for email in emails]
        request = {
            "owner_kind": "user", "owner_id": owner_id, "actor_agent_id": actor_id,
            "title": "  Terrarium synthétique  ", "document_format": "text",
            "folder": "  Cultures / Atelier  ",
        }
        reference = await legacy.post(DOCUMENTS, headers=actor, json=request)
        assert reference.status_code == 201, reference.text
        await expect_listener(endpoint, LISTENER)
        owner_socket, foreign_socket = [
            await stack.enter_async_context(document_client().connect(
                endpoint, {"token": headers["Authorization"].split()[1], "events": [UPDATE]},
                ["polling", "websocket"],
            ))
            for headers in (actor, other)
        ]
        before = await counts()
        created = await native.post(DOCUMENTS, headers=actor, json=request)
        assert created.status_code == 201, created.text
        receipt = created.json()
        document_id = receipt["id"]
        event = await event_from(owner_socket)
        assert event["id"] == document_id and event["owner_user_id"] == owner_id, event
        await foreign_socket.expect_no_event()
        await owner_socket.expect_no_event()

        def exact_projection(item):
            return {key: value for key, value in item.items()
                    if key not in {"id", "document_id", "primary_url", "created_at"}}

        assert exact_projection(receipt) == exact_projection(reference.json())
        assert receipt["title"] == "Terrarium synthétique"
        assert receipt["metadata"] == {"document_path": "Cultures/Atelier"}
        assert receipt["revision"] == receipt["lock_version"] == 1
        assert receipt["grants"] == [] and receipt["owner_agent_id"] is None
        assert receipt["access"] == {"can_read": True, "can_write": True}
        url = f"{DOCUMENTS}/{document_id}"
        reopened = await native.get(url, headers=actor)
        assert reopened.status_code == 200 and reopened.json()["item"]["payload"]["text"] == "", reopened.text
        assert (await native.get(url, headers=other)).status_code == 403
        immutable = await native.get(f"{url}/content-revisions/1", headers=actor)
        assert immutable.status_code == 200 and immutable.json()["author_user_id"] == owner_id, immutable.text
        old_after = await legacy.get(url, headers=actor)
        assert old_after.status_code == 200 and old_after.json() == reopened.json(), old_after.text
        async with committed_database() as reader:
            identity = await reader.get(Document, UUID(document_id))
            stored = (await reader.execute(text("""
                SELECT s.global_access,s.group_access,r.author_user_id,r.author_agent_id,
                       r.content=d.content,r.content_hash=d.content_hash,r.document_content_version,
                       (SELECT count(*) FROM share_effective_access a
                        WHERE a.share_id=s.id AND a.user_id=:user AND a.can_write),
                       (SELECT count(*) FROM memory_automation_jobs j
                        WHERE j.kind='document_projection' AND j.payload->>'identity'=d.id::text)
                FROM documents d JOIN share_configs s ON s.id=d.share_id
                JOIN document_revisions r ON r.document_id=d.id WHERE d.id=CAST(:id AS uuid)
            """), {"user": owner_id, "id": document_id})).one()
            assert identity is not None and identity.owner_user_id == owner_id
            assert tuple(stored) == (0, 0, owner_id, None, True, True, True, 1, 1)
        assert await counts() == tuple(value + 1 for value in before)

        committed = await counts()
        for invalid, status, headers in (
            (request, 403, other),
            ({**request, "owner_id": other_id}, 403, actor),
            ({**request, "actor_agent_id": other_agent}, 404, actor),
            ({**request, "owner_kind": "agent", "owner_id": actor_id, "actor_agent_id": None}, 422, actor),
            ({**request, "folder": "Terrarium/../escape"}, 422, actor),
            ({**request, "title": "token=synthetic-fixture-only"}, 422, actor),
            ({**request, "title": "   "}, 422, actor),
            ({**request, "document_format": "process"}, 422, actor),
            ({**request, "document_format": "data"}, 501, actor),
        ):
            denied = await native.post(DOCUMENTS, headers=headers, json=invalid)
            assert denied.status_code == status, denied.text
        await owner_socket.expect_no_event()
        await foreign_socket.expect_no_event()
        assert await counts() == committed
        assert (await native.get(url, headers=actor)).json() == reopened.json()

        # A late SQL failure must roll back the owner and policy too.
        async with committed_database.begin() as writer:
            await writer.execute(text("""ALTER TABLE public.document_revisions
                ADD CONSTRAINT document_create_fixture_rollback CHECK (title <> 'Synthetic SQL refusal') NOT VALID"""))
        failed = await native.post(DOCUMENTS, headers=actor, json={**request, "title": "Synthetic SQL refusal"})
        async with committed_database.begin() as writer:
            await writer.execute(text("ALTER TABLE public.document_revisions DROP CONSTRAINT document_create_fixture_rollback"))
        assert failed.status_code == 500, failed.text
        assert await counts() == committed
        await owner_socket.expect_no_event()

        alternate = await login(emails[0])
        chosen = await native.post("/api/authorize/switch-role", headers=alternate, json={"role_id": assigner_id})
        assert chosen.status_code == 200, chosen.text
        elevated = {"Authorization": f"Bearer {chosen.json()['access_token']}"}
        delegated = await native.post(DOCUMENTS, headers=elevated, json={**request, "owner_id": other_id})
        assert delegated.status_code == 201, delegated.text
        assert delegated.json()["access"] == {"can_read": False, "can_write": False}
        distinct = f"{DOCUMENTS}/{delegated.json()['id']}"
        assert (await native.get(distinct, headers=elevated)).status_code == 403
        assert (await native.get(distinct, headers=other)).status_code == 200
        delegated_event = await event_from(foreign_socket)
        assert delegated_event["id"] == delegated.json()["id"]
        await owner_socket.expect_no_event()

        made_for_agent = await native.post(DOCUMENTS, headers=actor, json={
            **request, "owner_kind": "agent", "owner_id": actor_id,
        })
        assert made_for_agent.status_code == 201, made_for_agent.text
        agent_url = f"{DOCUMENTS}/{made_for_agent.json()['id']}"
        agent_history = await native.get(f"{agent_url}/content-revisions/1", headers=actor)
        assert agent_history.status_code == 200 and agent_history.json()["author_agent_id"] == actor_id
        assert (await event_from(owner_socket))["id"] == made_for_agent.json()["id"]
        await foreign_socket.expect_no_event()

        final = await counts()
        blocked: asyncio.Task[httpx.Response] | None = None
        try:
            async with committed_database.begin() as locker, committed_database() as observer:
                await locker.execute(text("SELECT id FROM public.users WHERE id=:id FOR UPDATE"), {"id": owner_id})
                blocker = await locker.scalar(text("SELECT pg_backend_pid()"))
                blocked = asyncio.create_task(native.post(DOCUMENTS, headers=actor, json=request))
                async with asyncio.timeout(3):
                    while True:
                        await observer.execute(text("SELECT pg_stat_clear_snapshot()"))
                        if await observer.scalar(text("""
                        SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname=current_database()
                            AND application_name='galaris-http-write' AND CAST(:pid AS integer)=ANY(pg_blocking_pids(pid)))
                        """), {"pid": blocker}):
                            break
                        await asyncio.sleep(.01)
                await locker.execute(delete(RolePrivilege).where(RolePrivilege.role_id == editor_id,
                                                                 RolePrivilege.privilege_id == edit_grant))
            denied = await blocked
            assert denied.status_code == 403, denied.text
        finally:
            if blocked is not None and not blocked.done():
                blocked.cancel()
                await asyncio.gather(blocked, return_exceptions=True)
        assert await counts() == final
        await owner_socket.expect_no_event()
        assert (await native.get(f"{DOCUMENTS}/{uuid4()}", headers=actor)).status_code == 403
