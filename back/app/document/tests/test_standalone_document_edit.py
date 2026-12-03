"""Use the Text editor request and the existing delayed history across restart."""

import asyncio
from contextlib import AsyncExitStack
from datetime import timedelta
from uuid import UUID

import httpx
import pytest
from sqlalchemy import delete, select, text

from app.document import Document, DocumentRevision
from app.share import ShareGrant
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.socket.tests.test_socket_document import LISTENER, UPDATE, document_client
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user.models import User
from core.user.user_service import encrypt_password

PASSWORD = "Synthetic document autosave fixture 15"
DOCUMENTS = "/api/documents"
MARKUP_ONE = "<p>Première note synthétique.</p>"
MARKUP_TWO = "<p>Dernière note synthétique avec <strong>une emphase</strong>.</p>"
MARKUP_GRANT = "<p>Note de collaboration synthétique.</p>"
TITLE = "Plan synthétique révisé"
KEYWORDS = ["Équipe", "équipe", "Straße", "STRASSE", "Résumé"]


@pytest.mark.asyncio
@pytest.mark.parametrize("with_metadata", [False, True], ids=["quiet-after-fence", "combined-editor-save"])
async def test_native_text_autosave_uses_live_shares_and_seals_one_history_after_restart(
    committed_database, monkeypatch, with_metadata,
):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    async with committed_database.begin() as writer:
        edit = (await writer.scalars(select(Privilege).where(Privilege.code == "DOCUMENT_EDIT"))).one()
        role = Role(code="synthetic-document-autosave", privileges=[edit])
        passhash = encrypt_password(PASSWORD)
        people = [
            User(email=f"synthetic-document-autosave-{name}@example.com", is_active=True,
                 hashed_password=passhash, language="en")
            for name in ("owner", "writer", "stranger")
        ]
        writer.add_all([role, *people])
        await writer.flush()
        writer.add_all(Assignment(user_id=user.id, role_id=role.id, is_default=True) for user in people)
        owner_id, writer_id, _ = [user.id for user in people]
        emails = [user.email for user in people]

    async def login(client, email):
        response = await client.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
        assert response.status_code == 200, response.text
        return {"Authorization": f"Bearer {response.json()['access_token']}", "X-Editorial-Profile-Version": "1"}

    def update(receipt, markup, **fields):
        return {**tokens(receipt), "payload": {"text": markup}, "media_type": "text/html", **fields}

    def tokens(receipt):
        return {
            "expected_revision": receipt["revision"],
            "expected_lock_version": receipt["lock_version"],
        }

    async def initial(client, headers):
        created = await client.post(DOCUMENTS, headers=headers, json={
            "owner_kind": "user", "owner_id": owner_id, "title": "Synthetic autosave item",
        })
        assert created.status_code == 201, created.text
        return f"{DOCUMENTS}/{created.json()['id']}", created.json()

    async def job(identity):
        async with committed_database() as reader:
            return (await reader.execute(text("""
                SELECT status, available_at, payload, available_at > now() AS waiting
                FROM public.document_automation_jobs WHERE idempotency_key='document_revision:'||:id
            """), {"id": identity})).one_or_none()

    async def versions(identity):
        async with committed_database() as reader:
            return list(await reader.scalars(select(DocumentRevision.revision)
                .where(DocumentRevision.document_id == UUID(identity)).order_by(DocumentRevision.revision)))

    def comparable(item):
        return {key: value for key, value in item.items() if key not in {
            "id", "document_id", "primary_url", "created_at", "updated_at",
        }}

    async def sharing_waiter(reader, blocker):
        async with asyncio.timeout(3):
            while True:
                await reader.execute(text("SELECT pg_stat_clear_snapshot()"))
                if await reader.scalar(text("""
                    SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname=current_database()
                    AND application_name='galaris-http-write' AND CAST(:pid AS integer)=ANY(pg_blocking_pids(pid)))
                """), {"pid": blocker}):
                    return
                await asyncio.sleep(.01)

    async with AsyncExitStack() as stack:
        _, endpoint = await stack.enter_async_context(mounted_socket())
        native = await stack.enter_async_context(httpx.AsyncClient(base_url=endpoint, timeout=5, trust_env=False))
        legacy = await stack.enter_async_context(httpx.AsyncClient(
            transport=httpx.ASGITransport(app=app), base_url="http://localhost",
        ))
        owner, collaborator, stranger = [await login(native, email) for email in emails]
        url, old = await initial(native, owner)
        oracle_url, oracle_old = await initial(legacy, owner)
        identity = old["id"]
        async with committed_database.begin() as writer:
            stored = await writer.get(Document, UUID(identity))
            assert stored is not None
            share = stored.share_id
            writer.add(ShareGrant(share_id=share, user_id=writer_id, can_write=True))

        await expect_listener(endpoint, LISTENER)
        owner_socket, writer_socket, stranger_socket = [
            await stack.enter_async_context(document_client().connect(endpoint,
                {"token": headers["Authorization"].split()[1], "events": [UPDATE]}, ["websocket"]))
            for headers in (owner, collaborator, stranger)
        ]

        async def event(client, revision, lock_version=None):
            name, payload = await asyncio.wait_for(client.events.get(), 3)
            assert name == UPDATE and payload["data"]["id"] == identity and payload["data"]["revision"] == revision
            if lock_version is not None:
                assert payload["data"]["lock_version"] == lock_version

        changes = {"title": TITLE, "keywords": KEYWORDS} if with_metadata else {}
        reference = await legacy.patch(oracle_url, headers=owner, json=update(oracle_old, MARKUP_ONE, **changes))
        assert reference.status_code == 200, reference.text
        if with_metadata:
            result = await native.patch(url, headers=owner, json=update(old, MARKUP_ONE, **changes))
            release_watermark = None
        else:
            async with asyncio.TaskGroup() as tasks:
                async with committed_database.begin() as locker, committed_database() as reader:
                    await locker.execute(text("SELECT pg_advisory_xact_lock(1195656264, 0)"))
                    blocker = await locker.scalar(text("SELECT pg_backend_pid()"))
                    pending_save = tasks.create_task(native.patch(url, headers=owner, json=update(old, MARKUP_ONE)))
                    await sharing_waiter(reader, blocker)
                    release_watermark = await locker.scalar(text("SELECT clock_timestamp()"))
                result = await pending_save
        assert result.status_code == 200, result.text
        first = result.json()
        assert comparable(first) == comparable(reference.json())
        if with_metadata:
            assert first["title"] == TITLE and first["keywords"] == ["Équipe", "Straße", "Résumé"]
        assert first["revision"] == first["lock_version"] == 2
        await event(owner_socket, 2)
        await event(writer_socket, 2)
        await stranger_socket.expect_no_event()
        saved_job = await job(identity)
        assert saved_job.status == "pending" and saved_job.waiting and saved_job.payload["revision"] == 2
        if release_watermark is not None:
            assert saved_job.available_at >= release_watermark + timedelta(minutes=5)
        assert await versions(identity) == [1]

        conflict = await native.patch(url, headers=owner, json=update(old, MARKUP_TWO))
        assert conflict.status_code == 409, conflict.text
        no_change = await native.patch(url, headers=owner, json=update(first, MARKUP_ONE, **changes))
        assert no_change.status_code == 200 and no_change.json() == first, no_change.text
        assert await job(identity) == saved_job
        await owner_socket.expect_no_event()
        declined = await native.patch(url, headers=stranger, json=update(first, MARKUP_TWO))
        assert declined.status_code == 403, declined.text
        await stranger_socket.expect_no_event()

        # A document race with the same browser version permits exactly one
        # update, not two overlapping versions or two delayed jobs.
        concurrent = await asyncio.gather(*[
            native.patch(url, headers=owner, json=update(first, MARKUP_TWO)) for _ in range(2)
        ])
        assert sorted(result.status_code for result in concurrent) == [200, 409]
        second = next(result.json() for result in concurrent if result.status_code == 200)
        assert second["revision"] == second["lock_version"] == 3
        await event(owner_socket, 3)
        await event(writer_socket, 3)
        await owner_socket.expect_no_event()
        assert await versions(identity) == [1]

        # A share is a real write authority. It is not a permanent capability
        # attached to this session or to a previously acquired version token.
        shared = await native.patch(url, headers=collaborator, json=update(second, MARKUP_GRANT))
        assert shared.status_code == 200, shared.text
        last = shared.json()
        assert last["revision"] == 4
        await event(owner_socket, 4)
        await event(writer_socket, 4)
        await stranger_socket.expect_no_event()

        blocked: asyncio.Task[httpx.Response] | None = None
        try:
            async with committed_database.begin() as locker, committed_database() as reader:
                await locker.execute(text("SELECT pg_advisory_xact_lock(1195656264, 0)"))
                blocker = await locker.scalar(text("SELECT pg_backend_pid()"))
                blocked = asyncio.create_task(native.patch(url, headers=collaborator, json=update(last, MARKUP_TWO)))
                await sharing_waiter(reader, blocker)
                await locker.execute(delete(ShareGrant).where(ShareGrant.share_id == share,
                                                               ShareGrant.user_id == writer_id))
            result = await blocked
            assert result.status_code == 403, result.text
        finally:
            if blocked is not None and not blocked.done():
                blocked.cancel()
                await asyncio.gather(blocked, return_exceptions=True)
        assert (await native.get(url, headers=collaborator)).status_code == 403
        deadline = await job(identity)
        assert deadline.status == "pending" and deadline.waiting
        assert deadline.available_at >= saved_job.available_at
        assert deadline.payload["revision"] == 4 and deadline.payload["author_user_id"] == writer_id
        assert await versions(identity) == [1]
        await owner_socket.expect_no_event()

        # Failing to stage the next history job cannot publish current bytes or
        # deliver an identified Socket wakeup.
        async with committed_database.begin() as writer:
            await writer.execute(text("""ALTER TABLE public.document_automation_jobs
                ADD CONSTRAINT document_edit_fixture_job_rollback
                    CHECK (payload->>'revision' IS DISTINCT FROM '5') NOT VALID"""))
        uncommitted = {"title": "Synthetic uncommitted title", "keywords": ["rollback"]} if with_metadata else {}
        failed = await native.patch(url, headers=owner, json=update(last, MARKUP_TWO, **uncommitted))
        async with committed_database.begin() as writer:
            await writer.execute(text("ALTER TABLE public.document_automation_jobs DROP CONSTRAINT document_edit_fixture_job_rollback"))
        assert failed.status_code == 500, failed.text
        assert await job(identity) == deadline
        reread = await native.get(url, headers=owner)
        assert reread.status_code == 200 and reread.json()["item"]["payload"]["text"] == MARKUP_GRANT
        assert reread.json()["item"]["title"] == last["title"] and reread.json()["item"]["keywords"] == last["keywords"]
        await owner_socket.expect_no_event()
        await writer_socket.expect_no_event()

        if with_metadata:
            submitted = {**tokens(last), "title": "Titre final synthétique", "keywords": []}
            unallowed = await native.patch(url, headers=collaborator, json=submitted)
            assert unallowed.status_code == 403, unallowed.text
            renamed = await native.patch(url, headers=owner, json=submitted)
            assert renamed.status_code == 200, renamed.text
            assert renamed.json()["title"] == submitted["title"] and renamed.json()["keywords"] == []
            assert renamed.json()["revision"] == 4 and renamed.json()["lock_version"] == last["lock_version"] + 1
            await event(owner_socket, 4, renamed.json()["lock_version"])
            await writer_socket.expect_no_event()
            await stranger_socket.expect_no_event()
            assert await job(identity) == deadline
            assert await versions(identity) == [1]
            conflict = await native.patch(url, headers=owner, json={**tokens(last), "title": "Titre périmé"})
            assert conflict.status_code == 409, conflict.text
            fresh = await native.get(url, headers=owner)
            assert fresh.status_code == 200
            assert fresh.json()["item"]["title"] == submitted["title"] and fresh.json()["item"]["keywords"] == []
            assert fresh.json()["item"]["payload"]["text"] == MARKUP_GRANT
            assert await job(identity) == deadline

    # Advance only the durable timer, with the old process stopped. The new
    # real worker resumes it, never inserts the intermediate autosaves.
    async with committed_database.begin() as writer:
        await writer.execute(text("""UPDATE public.document_automation_jobs SET available_at=now()-interval '1 second'
            WHERE idempotency_key='document_revision:'||:id"""), {"id": identity})
    async with mounted_socket() as (_, endpoint), httpx.AsyncClient(base_url=endpoint, timeout=5, trust_env=False) as fresh:
        async with asyncio.timeout(7):
            while (await job(identity)).status != "success":
                await asyncio.sleep(.05)
        assert await versions(identity) == [1, 4]
        historical = await fresh.get(f"{url}/content-revisions/4", headers=owner)
        assert historical.status_code == 200, historical.text
        assert historical.json()["author_user_id"] == writer_id and historical.json()["content"] == MARKUP_GRANT
        assert (await fresh.get(f"{url}/content-revisions/4", headers=collaborator)).status_code == 403
