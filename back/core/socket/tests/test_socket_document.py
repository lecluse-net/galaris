"""Document sockets preserve the public event, live audience and transaction boundary."""

import asyncio
from contextlib import AsyncExitStack
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import delete, text
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent import Agent, Title
from app.document import Document
from app.share import ShareGrant
from core.database import get_db_session
from core.socket.tests.socket_wire import Client
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user import create_access_token
from core.user.models import User
from tests.authorization_fixtures import grant_privileges
from tests.native_storage import native_storage_mounts as native_storage_mounts

UPDATE = "document.update"
INVALIDATE = "document.invalidate"
LISTENER = "socket_document_listener"


def document_client() -> Client:
    client = Client()
    client.socket.on(UPDATE, lambda payload: client.events.put_nowait((UPDATE, payload)))
    client.socket.on(INVALIDATE, lambda payload: client.events.put_nowait((INVALIDATE, payload)))
    return client


async def notify(db: AsyncSession, document: UUID | str) -> None:
    await db.execute(text("SELECT pg_notify('galaris_document_update', :payload)"), {"payload": str(document)})


async def change(db: AsyncSession, document: UUID, version: int) -> None:
    await db.execute(text("UPDATE documents SET lock_version = :version WHERE id = :id"), {
        "version": version,
        "id": document,
    })
    await notify(db, document)


async def expect_update(client: Client, document: UUID, owner: int, version: int) -> None:
    assert await asyncio.wait_for(client.events.get(), 3) == (UPDATE, {"data": {
        "id": str(document),
        "node_kind": "document",
        "owner_agent_id": None,
        "owner_user_id": owner,
        "revision": 1,
        "lock_version": version,
        "media_type": "text/html",
        "content_profile": "document",
        "content_profile_version": 1,
    }})


@pytest.mark.asyncio
@pytest.mark.usefixtures("native_storage_mounts")
async def test_document_updates_use_live_acl_and_never_replay_identified_payloads() -> None:
    async with get_db_session() as db:
        accounts = [
            User(email=f"socket-document-{index}@example.test", is_active=True, hashed_password="unused")
            for index in range(6)
        ]
        owner, reader, unrelated, no_privilege, manager, global_manager = accounts
        title = Title(label="Synthetic document Agent", gender="M")
        db.add_all([*accounts, title])
        await db.flush()
        for account, privileges in (
            (owner, ("DOCUMENT_EDIT",)), (reader, ("DOCUMENT_ACCESS",)),
            (unrelated, ("DOCUMENT_ADMIN",)), (manager, ("DOCUMENT_ACCESS",)),
            (global_manager, ("DOCUMENT_ACCESS", "AGENT_MANAGE_ALL")),
        ):
            await grant_privileges(db, account.id, *privileges)
        document = Document(
            id=uuid4(), title="Synthetic socket document", owner_user_id=owner.id, provider_code="native",
            resource_id="", content="<p>Synthetic</p>", content_hash="0" * 64, content_profile_version=1,
        )
        agent = Agent(
            code="socket-shared-document-agent", first_name="Synthetic", last_name="Agent",
            title_id=title.id, user_id=manager.id,
        )
        db.add_all([document, agent])
        await db.flush()
        db.add_all(ShareGrant(share_id=document.share_id, user_id=account.id, can_write=False)
                   for account in (reader, no_privilege))
        db.add(ShareGrant(share_id=document.share_id, agent_id=agent.id, can_write=False))
        await db.commit()
        doc, owner_id, reader_id, share, agent_id = document.id, owner.id, reader.id, document.share_id, agent.id
        tokens = [
            create_access_token({"sub": account.email, "user_id": account.id, "auth_version": account.auth_version})
            for account in accounts
        ]

    async with mounted_socket() as (process, endpoint), AsyncExitStack() as stack:
        await expect_listener(endpoint, LISTENER)
        editor, viewer, stranger, wrong_role, local_admin, global_admin = [
            await stack.enter_async_context(document_client().connect(
                endpoint, {"token": token, "events": [UPDATE, INVALIDATE]}, ["polling", "websocket"],
            ))
            for token in tokens
        ]

        async with get_db_session() as db:
            await change(db, doc, 2)
            await editor.expect_no_event()
            await db.rollback()
        await editor.expect_no_event()
        await viewer.expect_no_event()

        async with httpx.AsyncClient(
            base_url=endpoint, timeout=5, trust_env=False, headers={"Authorization": f"Bearer {tokens[0]}"},
        ) as http:
            attachments = f"/api/documents/{doc}/attachments"
            uploaded = await http.post(attachments, files={
                "file": ("synthetic.txt", b"Attachment for the Socket.IO qualification.", "text/plain"),
            })
            assert uploaded.status_code == 201, uploaded.text
            listing = await http.get(attachments)
            assert listing.status_code == 200 and [item["id"] for item in listing.json()] == [uploaded.json()["id"]]
        await expect_update(editor, doc, owner_id, 2)
        await expect_update(viewer, doc, owner_id, 2)
        await expect_update(local_admin, doc, owner_id, 2)
        await expect_update(global_admin, doc, owner_id, 2)
        await editor.expect_no_event()
        await stranger.expect_no_event()
        await wrong_role.expect_no_event()

        async with get_db_session() as db:
            await db.execute(delete(ShareGrant).where(ShareGrant.share_id == share, ShareGrant.user_id == reader_id))
            stored_agent = await db.get(Agent, agent_id)
            assert stored_agent is not None
            stored_agent.user_id = owner_id
            await notify(db, "never trust payloads with arbitrary metadata")
            await change(db, doc, 3)
            # The same advisory signal is delivered only once for this commit.
            await notify(db, doc)
        await expect_update(editor, doc, owner_id, 3)
        await expect_update(global_admin, doc, owner_id, 3)
        await editor.expect_no_event()
        await viewer.expect_no_event()
        await local_admin.expect_no_event()
        assert viewer.socket.connected

        async with get_db_session() as db:
            stopped = await db.scalar(text("""
                SELECT pg_terminate_backend(pid)
                FROM pg_stat_activity
                WHERE application_name = 'galaris-postgres-listen'
                AND datname = current_database() AND query LIKE '%galaris_document_update%'
            """))
        assert stopped is True
        await expect_listener(endpoint, LISTENER, healthy=False)
        async with get_db_session() as db:
            await change(db, doc, 4)
        await expect_listener(endpoint, LISTENER, restarts=1)
        for client in (editor, viewer, stranger, local_admin, global_admin):
            await client.next_event(INVALIDATE)
        await editor.expect_no_event()
        await wrong_role.expect_no_event()

        async with get_db_session() as db:
            await change(db, doc, 5)
        await expect_update(editor, doc, owner_id, 5)
        await expect_update(global_admin, doc, owner_id, 5)
        await viewer.expect_no_event()
        process.terminate()
        assert await asyncio.wait_for(process.wait(), 7) == 0
