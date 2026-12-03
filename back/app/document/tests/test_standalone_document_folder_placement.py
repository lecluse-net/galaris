"""The real editor's move into a private, non-root Document folder."""

import asyncio
from contextlib import AsyncExitStack
from uuid import UUID

import httpx
import pytest
from sqlalchemy import select, text

from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.socket.tests.test_socket_document import INVALIDATE, LISTENER, document_client
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user.models import User
from core.user.user_service import encrypt_password

API = "/api/documents"
CLASSIFICATION = "document.classification"


@pytest.mark.asyncio
async def test_native_move_into_personal_folder_preserves_order_and_removes_only_inherited_access(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic personal folder placement 63"
    async with committed_database.begin() as writer:
        codes = ["DOCUMENT_ACCESS", "DOCUMENT_EDIT"]
        privileges = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        roles = [Role(code=f"synthetic-folder-placement-{label}", privileges=[privileges[code]])
                 for label, code in zip(("reader", "editor"), codes, strict=True)]
        people = [User(email=f"synthetic-folder-placement-{name}@example.com", display_name=name,
                       language="en", is_active=True, hashed_password=encrypt_password(password))
                  for name in ("Editor", "Reader", "Outsider")]
        writer.add_all([*roles, *people])
        await writer.flush()
        owner_id, reader_id, _ = [person.id for person in people]
        emails = [person.email for person in people]
        writer.add_all(Assignment(user_id=person.id, role_id=roles[int(person.id == owner_id)].id, is_default=True)
                       for person in people)

    async def login(client, email):
        response = await client.post("/api/auth/login-json", json={"email": email, "password": password})
        assert response.status_code == 200, response.text
        return {"Authorization": f"Bearer {response.json()['access_token']}"}

    async def tag(client, headers, name, parent=None):
        response = await client.post(f"{API}/tags", headers=headers, json={"name": name, "parent_id": parent})
        assert response.status_code == 200, response.text
        return response.json()

    async def document(client, headers, title):
        response = await client.post(API, headers=headers,
            json={"title": title, "owner_kind": "user", "owner_id": owner_id})
        assert response.status_code == 201, response.text
        return response.json()["id"]

    async def move(client, headers, doc, folder, **kwargs):
        return await client.put(f"{API}/{doc}/tags", headers=headers, json={"tag_id": folder, **kwargs})

    async def branch(client, headers, folder):
        response = await client.post(f"{API}/library", headers=headers, json={
            "tag_id": folder, "classification": "classified", "sort_by": "position", "include_descendants": False,
        })
        assert response.status_code == 200, response.text
        return [(entry["item"]["id"], entry["position"]) for entry in response.json()["entries"]]

    async def state(doc):
        async with committed_database() as db:
            item = (await db.execute(text("""
                SELECT d.revision,d.lock_version,
                    EXISTS(SELECT FROM public.share_grants g WHERE g.share_id=d.share_id AND g.user_id=:reader) AS grant_exists,
                    EXISTS(SELECT FROM public.share_effective_access e WHERE e.share_id=d.share_id AND e.user_id=:reader) AS can_read
                FROM public.documents d WHERE d.id=:doc
            """), {"doc": UUID(doc), "reader": reader_id})).one()
            placements = (await db.execute(text("""
                SELECT t.user_id, a.tag_id::text, a.position FROM public.document_tag_assignments a
                JOIN public.document_tags t ON t.id=a.tag_id WHERE a.document_id=:doc ORDER BY t.user_id,a.tag_id
            """), {"doc": UUID(doc)})).all()
            return item, placements

    async with AsyncExitStack() as stack:
        _, endpoint = await stack.enter_async_context(mounted_socket())
        native = await stack.enter_async_context(httpx.AsyncClient(base_url=endpoint, timeout=5, trust_env=False))
        legacy = await stack.enter_async_context(httpx.AsyncClient(
            transport=httpx.ASGITransport(app=app), base_url="http://localhost",
        ))
        owner, reader, outsider = [await login(native, email) for email in emails]
        foreign = (await tag(legacy, outsider, "Synthetic foreign folder"))["id"]

        async def seed(server, prefix):
            # Fixture creation uses real API calls even on the pre-fix builder.
            # The mutation being qualified below starts with the same DB facts.
            old = await tag(legacy, owner, f"{prefix} shared folder")
            root = await tag(legacy, owner, f"{prefix} root folder")
            target = await tag(legacy, owner, f"{prefix} nested private folder", root["id"])
            child = await tag(legacy, owner, f"{prefix} first nested entry", target["id"])
            assert child["position"] == 1 and child["parent_id"] == target["id"]
            other = await tag(legacy, reader, f"{prefix} reader's personal folder")
            sharing = f"{API}/tags/{old['id']}/sharing"
            folder_state = await legacy.get(sharing, headers=owner)
            assert folder_state.status_code == 200, folder_state.text
            folder_share = await legacy.put(sharing, headers=owner, json={
                "level": "private", "expected_lock_version": folder_state.json()["lock_version"],
                "grants": [{"kind": "user", "id": reader_id, "can_write": False}],
            })
            assert folder_share.status_code == 200, folder_share.text
            doc = await document(server, owner, f"{prefix} movable document")
            sibling = await document(server, owner, f"{prefix} existing child")
            assert (await move(legacy, owner, doc, old["id"])).status_code == 204
            assert (await move(legacy, owner, sibling, target["id"])).status_code == 204
            assert (await move(legacy, reader, doc, other["id"])).status_code == 204
            return doc, sibling, old["id"], target["id"], other["id"]

        doc, sibling, old, target, other = await seed(native, "Synthetic native")
        p_doc, p_sibling, p_old, p_target, p_other = await seed(legacy, "Synthetic oracle")
        assert await branch(native, owner, target) == [(sibling, 2)]
        assert await branch(native, reader, other) == [(doc, 1)]
        before, other_placement = await state(doc)
        assert before.can_read and before.grant_exists
        assert other_placement == [(owner_id, old, 1), (reader_id, other, 1)]

        await expect_listener(endpoint, LISTENER)
        watchers = [document_client() for _ in range(3)]
        for client, headers in zip(watchers, (owner, reader, outsider), strict=True):
            client.socket.on(CLASSIFICATION, lambda payload, client=client: client.events.put_nowait((CLASSIFICATION, payload)))
            await stack.enter_async_context(client.connect(endpoint, {
                "token": headers["Authorization"].split()[1], "events": [CLASSIFICATION, INVALIDATE],
            }, ["websocket"]))

        reference = await move(legacy, owner, p_doc, p_target)
        assert reference.status_code == 204, reference.text
        moved = await move(native, owner, doc, target)
        assert moved.status_code == 204, moved.text
        for client in watchers:
            assert await asyncio.wait_for(client.events.get(), 3) == (INVALIDATE, {"data": {}})
        assert await asyncio.wait_for(watchers[0].events.get(), 3) == (CLASSIFICATION, {"data": {
            "user_id": owner_id, "document_ids": [doc], "tag_ids": [old, target],
            "tags_changed": False, "list_changed": False,
        }})
        await asyncio.gather(*(client.expect_no_event() for client in watchers[1:]))
        assert await branch(native, owner, target) == [(sibling, 2), (doc, 3)]
        assert await branch(legacy, owner, p_target) == [(p_sibling, 2), (p_doc, 3)]
        assert await branch(native, owner, old) == []
        assert await branch(native, reader, other) == await branch(legacy, reader, p_other) == []
        assert (await native.get(f"{API}/{doc}", headers=reader)).status_code == 403
        after, placements = await state(doc)
        assert after.revision == before.revision and not after.can_read and not after.grant_exists
        assert placements == [(owner_id, target, 3), (reader_id, other, 1)]

        for client, item, folder in ((native, doc, target), (legacy, p_doc, p_target)):
            assert (await move(client, owner, item, foreign)).status_code == 404
            assert (await move(client, owner, item, folder, at_root=True)).status_code == 422
            assert (await move(client, reader, item, folder)).status_code == 403
        assert await state(doc) == (after, placements)
        await asyncio.gather(*(client.expect_no_event() for client in watchers))
