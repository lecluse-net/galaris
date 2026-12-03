"""Exercise the editor's personal Document placement over HTTP and Socket.IO."""

import asyncio
from contextlib import AsyncExitStack
from uuid import UUID

import httpx
import pytest
from sqlalchemy import select, text

from app.document import DocumentTag, DocumentTagAssignment
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.socket.tests.test_socket_document import INVALIDATE, LISTENER, document_client
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user.models import User
from core.user.user_service import encrypt_password

API = "/api/documents"
CLASSIFICATION = "document.classification"


@pytest.mark.asyncio
async def test_native_parent_order_and_root_use_personal_placement_and_live_inheritance(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic Document placement fixture 73"
    async with committed_database.begin() as writer:
        codes = ["DOCUMENT_ACCESS", "DOCUMENT_EDIT"]
        privileges = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        roles = [Role(code=f"synthetic-placement-{code}", privileges=[privileges[priv]])
                 for code, priv in zip(("reader", "editor"), codes, strict=True)]
        accounts = [User(email=f"synthetic-placement-{name}@example.com", display_name=f"Synthetic {name}",
                         is_active=True, language="en", hashed_password=encrypt_password(password))
                    for name in ("owner", "reader", "outsider")]
        writer.add_all([*roles, *accounts])
        await writer.flush()
        owner_id, reader_id, outsider_id = [user.id for user in accounts]
        emails = [user.email for user in accounts]
        writer.add_all(Assignment(user_id=user.id, role_id=roles[0 if user.id == reader_id else 1].id, is_default=True)
                       for user in accounts)

    async def login(client, email):
        response = await client.post("/api/auth/login-json", json={"email": email, "password": password})
        assert response.status_code == 200, response.text
        return {"Authorization": f"Bearer {response.json()['access_token']}"}

    async def create(client, headers, title, account=owner_id):
        created = await client.post(API, headers=headers,
            json={"title": title, "owner_kind": "user", "owner_id": account})
        assert created.status_code == 201, created.text
        return created.json()

    async def setup(client, headers, outsider):
        parent, middle, leaf, sibling = [await create(client, headers, f"Synthetic {kind}")
                                         for kind in ("Parent", "Middle", "Leaf", "Sibling")]
        hidden = await create(client, outsider, "Synthetic private placement target", outsider_id)
        share = await client.put(f"{API}/{parent['id']}/sharing-level", headers=headers, json={
            "level": "private", "expected_lock_version": parent["lock_version"],
            "grants": [{"kind": "user", "id": reader_id, "can_write": False}],
        })
        assert share.status_code == 200, share.text
        async with committed_database.begin() as writer:
            tag = DocumentTag(user_id=owner_id, name="Synthetic original folder")
            preserved = DocumentTag(user_id=reader_id, name="Synthetic independent folder")
            writer.add_all([tag, preserved])
            await writer.flush()
            writer.add_all(DocumentTagAssignment(tag_id=placement.id, document_id=UUID(middle["id"]))
                           for placement in (tag, preserved))
            folder_id, other_folder_id = str(tag.id), str(preserved.id)
        return [item["id"] for item in (parent, middle, leaf, sibling, hidden)], folder_id, other_folder_id

    async def branch(client, headers, **filters):
        response = await client.post(f"{API}/library", headers=headers,
            json={"sort_by": "position", "include_descendants": False, **filters})
        assert response.status_code == 200, response.text
        return [(entry["item"]["id"], entry["position"], entry["parent_document_id"])
                for entry in response.json()["entries"]]

    async def nested(client, headers, document, parent):
        return await client.put(f"{API}/{document}/parent", headers=headers, json={"parent_document_id": parent})

    async def order(client, headers, document, parent, anchor):
        return await client.put(f"{API}/order", headers=headers, json={
            "node": {"kind": "document", "id": document}, "parent_id": None,
            "parent_document_id": parent, "list_only": False,
            "anchor": {"kind": "document", "id": anchor}, "after": False,
        })

    async def root(client, headers, document):
        return await client.put(f"{API}/{document}/tags", headers=headers, json={"tag_id": None, "at_root": True})

    async def inherited(*documents):
        async with committed_database() as reader:
            return (await reader.execute(text("""
                SELECT d.id::text,d.revision,d.lock_version,
                    EXISTS(SELECT FROM public.share_grants g WHERE g.share_id=d.share_id AND g.user_id=:user) AS direct_acl,
                    EXISTS(SELECT FROM public.share_effective_access g WHERE g.share_id=d.share_id AND g.user_id=:user) AS effective
                FROM public.documents d WHERE d.id=ANY(CAST(:ids AS uuid[]))
                ORDER BY array_position(CAST(:ids AS uuid[]),d.id)
            """), {"ids": [UUID(d) for d in documents], "user": reader_id})).all()

    async def projection_count(document):
        async with committed_database() as reader:
            return await reader.scalar(text("""
                SELECT count(*) FROM public.memory_automation_jobs WHERE kind='document_projection'
                AND idempotency_key LIKE :operation
            """), {"operation": f"document_projection:{document}:classification:%"})

    async with AsyncExitStack() as stack:
        _, endpoint = await stack.enter_async_context(mounted_socket())
        native = await stack.enter_async_context(httpx.AsyncClient(base_url=endpoint, timeout=5, trust_env=False))
        legacy = await stack.enter_async_context(httpx.AsyncClient(transport=httpx.ASGITransport(app=app),
                                                                 base_url="http://localhost"))
        owner, reader, outsider = [await login(native, email) for email in emails]
        (parent, middle, leaf, sibling, hidden), folder, other_folder = await setup(native, owner, outsider)
        (p_parent, p_middle, p_leaf, p_sibling, p_hidden), _, _ = await setup(legacy, owner, outsider)
        await expect_listener(endpoint, LISTENER)
        clients = [document_client() for _ in range(3)]
        for client, headers in zip(clients, (owner, reader, outsider), strict=True):
            client.socket.on(CLASSIFICATION, lambda payload, client=client: client.events.put_nowait((CLASSIFICATION, payload)))
            await stack.enter_async_context(client.connect(endpoint, {
                "token": headers["Authorization"].split()[1], "events": [CLASSIFICATION, INVALIDATE],
            }, ["websocket"]))
        owner_events, reader_events, outsider_events = clients

        async def event(user, ids, tags=(), changed=False, list_changed=True, classification_client=owner_events):
            if changed:
                for client in clients:
                    assert await asyncio.wait_for(client.events.get(), 3) == (INVALIDATE, {"data": {}})
            assert await asyncio.wait_for(classification_client.events.get(), 3) == (CLASSIFICATION, {"data": {
                "user_id": user, "document_ids": list(ids), "tag_ids": list(tags),
                "tags_changed": False, "list_changed": list_changed,
            }})
            await asyncio.gather(*(client.expect_no_event() for client in clients if client is not classification_client))

        # This is the editor's create-under-parent request; it also seeds an
        # existing sibling for the actual drag-and-drop ordering endpoint.
        reference = await nested(legacy, owner, p_sibling, p_parent)
        assert reference.status_code == 204, reference.text
        attached = await nested(native, owner, sibling, parent)
        assert attached.status_code == 204, attached.text
        await event(owner_id, [sibling, parent], changed=True)
        assert (await nested(legacy, owner, p_leaf, p_middle)).status_code == 204
        assert (await nested(native, owner, leaf, middle)).status_code == 204
        await event(owner_id, [leaf, middle])

        for client, first, last, p, concealed in ((native, middle, leaf, parent, hidden),
                                                  (legacy, p_middle, p_leaf, p_parent, p_hidden)):
            assert (await nested(client, owner, first, last)).status_code == 422
            assert (await nested(client, owner, first, concealed)).status_code == 404
            assert (await nested(client, reader, p, concealed)).status_code == 404
            assert (await nested(client, outsider, first, concealed)).status_code == 403
        await asyncio.gather(*(client.expect_no_event() for client in clients))

        assert (await order(legacy, owner, p_middle, p_parent, p_sibling)).status_code == 204
        moved = await order(native, owner, middle, parent, sibling)
        assert moved.status_code == 204, moved.text
        await event(owner_id, [middle, parent], tags=[folder], changed=True)
        assert await branch(native, owner, parent_document_id=parent) == [(middle, 1, parent), (sibling, 2, parent)]
        assert await branch(legacy, owner, parent_document_id=p_parent) == [(p_middle, 1, p_parent), (p_sibling, 2, p_parent)]
        for entry in (middle, leaf):
            assert (await native.get(f"{API}/{entry}", headers=reader)).status_code == 200
        statuses = await inherited(middle, leaf)
        assert all(row.revision == 1 and row.direct_acl and row.effective for row in statuses)
        assert await projection_count(middle) == 1

        # Read permission is sufficient to move a personal placement, never
        # someone else's. The reader's root move cannot touch the owner's tree.
        assert (await root(legacy, reader, p_middle)).status_code == 204
        reader_move = await root(native, reader, middle)
        assert reader_move.status_code == 204, reader_move.text
        await event(reader_id, [middle], tags=[other_folder], list_changed=False, classification_client=reader_events)
        assert await branch(native, owner, parent_document_id=parent) == [(middle, 1, parent), (sibling, 2, parent)]
        assert [(d, n) for d, _, n in await branch(native, reader, classification="root", document_ids=[middle])] == [(middle, None)]
        assert await inherited(middle, leaf) == statuses
        assert await projection_count(middle) == 2

        # A failed inherited-ACL update also rolls back the tree, outbox and
        # both kinds of notification from the attempted move.
        async with committed_database.begin() as writer:
            await writer.execute(text(f"""
                ALTER TABLE public.documents ADD CONSTRAINT fixture_fail_nesting_revocation
                CHECK (id <> '{UUID(leaf)}'::uuid OR visibility <> 'private') NOT VALID
            """))
        try:
            failed = await root(native, owner, middle)
            assert failed.status_code == 500, failed.text
            assert await branch(native, owner, parent_document_id=parent) == [(middle, 1, parent), (sibling, 2, parent)]
            assert await inherited(middle, leaf) == statuses
            assert await projection_count(middle) == 2
            await asyncio.gather(*(client.expect_no_event() for client in clients))
        finally:
            async with committed_database.begin() as writer:
                await writer.execute(text("ALTER TABLE public.documents DROP CONSTRAINT fixture_fail_nesting_revocation"))

        assert (await root(legacy, owner, p_middle)).status_code == 204
        released = await root(native, owner, middle)
        assert released.status_code == 204, released.text
        await event(owner_id, [middle, parent], changed=True)
        assert [(d, n) for d, _, n in await branch(native, owner, classification="root", document_ids=[middle])] == [(middle, None)]
        assert [(d, n) for d, _, n in await branch(legacy, owner, classification="root", document_ids=[p_middle])] == [(p_middle, None)]
        assert await branch(native, owner, parent_document_id=middle) == [(leaf, 1, middle)]
        for entry in (middle, leaf):
            assert (await native.get(f"{API}/{entry}", headers=reader)).status_code == 403
        assert all(row.revision == 1 and not row.direct_acl and not row.effective for row in await inherited(middle, leaf))
        assert await projection_count(middle) == 3

        # `parent:null` puts the document in the unclassified list, not the
        # manually placed root, and cannot erase the former reader's position.
        assert (await nested(legacy, owner, p_middle, None)).status_code == 204
        unclassified = await nested(native, owner, middle, None)
        assert unclassified.status_code == 204, unclassified.text
        await event(owner_id, [middle])
        assert await branch(native, owner, classification="root") == []
        assert [(d, n) for d, _, n in await branch(native, owner, classification="unclassified", document_ids=[middle])] == [(middle, None)]
        async with committed_database() as db:
            assert await db.scalar(text("SELECT at_root FROM public.document_list_positions WHERE document_id=:doc AND user_id=:user"),
                                   {"doc": UUID(middle), "user": reader_id}) is True
