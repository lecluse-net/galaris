"""The Library's inline rename preserves the existing private folder and its policy."""

import asyncio
from base64 import b64encode
from contextlib import AsyncExitStack
from datetime import datetime, timezone
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select, text

from app.document.models import DocumentTag
from app.share import ShareGrant
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.socket.tests.test_socket_document import LISTENER, document_client
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user.models import User
from core.user.user_service import encrypt_password


_ROUTE = "/api/documents/tags"
_EVENT = "document.classification"
_PASSWORD = "Synthetic credential for renaming a personal folder"
_ICON = "data:image/svg+xml;base64," + b64encode(
    b'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><circle cx="5" cy="5" r="3"/></svg>',
).decode("ascii")


@pytest.mark.asyncio
async def test_inline_rename_keeps_the_same_folder_icon_parent_and_live_policy(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    async with committed_database.begin() as writer:
        codes = ("DOCUMENT_ACCESS", "DOCUMENT_ADMIN", "AGENT_MANAGE_ALL", "SERVICE_ACCESS")
        privileges = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        grants = ((codes[0],), codes[1:3], (codes[3],))
        roles = [Role(code=f"synthetic-rename-folder-{index}", privileges=[privileges[c] for c in active])
                 for index, active in enumerate(grants)]
        hashed = encrypt_password(_PASSWORD)
        people = [User(email=f"synthetic-rename-folder-{name}@example.com", hashed_password=hashed, is_active=True)
                  for name in ("owner", "oracle", "admin", "blocked")]
        owner, oracle, admin, blocked = people
        writer.add_all([*roles, *people])
        await writer.flush()
        writer.add_all(Assignment(user_id=user.id, role_id=role.id, is_default=True)
                       for user, role in zip(people, (roles[0], roles[0], roles[1], roles[2]), strict=True))
        owner_id, oracle_id, admin_id = owner.id, oracle.id, admin.id
        read_role, read_privilege = roles[0].id, privileges[codes[0]].id

    async with AsyncExitStack() as stack:
        _, endpoint = await stack.enter_async_context(mounted_socket())
        native = await stack.enter_async_context(httpx.AsyncClient(base_url=endpoint, timeout=5, trust_env=False))
        legacy = await stack.enter_async_context(httpx.AsyncClient(
            transport=httpx.ASGITransport(app=app, raise_app_exceptions=False), base_url="http://localhost",
        ))

        async def token_for(account):
            signed = await native.post("/api/auth/login-json", json={"email": account.email, "password": _PASSWORD})
            assert signed.status_code == 200, signed.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        actor, reference, administrator, denied = [await token_for(user) for user in people]
        opened = []
        for server, headers in ((native, actor), (legacy, reference)):
            created = await server.post(_ROUTE, json={"name": "Nouveau dossier", "parent_id": None}, headers=headers)
            assert created.status_code == 200, created.text
            opened.append(created.json())
        folder, oracle_folder = opened
        assert folder["name"] == oracle_folder["name"] == "Nouveau dossier"

        await expect_listener(endpoint, LISTENER)
        sockets = [document_client(), document_client()]
        for client, headers in zip(sockets, (actor, administrator), strict=True):
            client.socket.on(_EVENT, lambda payload, client=client: client.events.put_nowait((_EVENT, payload)))
            await stack.enter_async_context(client.connect(endpoint, {
                "token": headers["Authorization"].split()[1], "events": [_EVENT],
            }, ["websocket"]))
        owner_socket, other_socket = sockets

        async def owner_change():
            assert await asyncio.wait_for(owner_socket.events.get(), 3) == (_EVENT, {"data": {
                "user_id": owner_id, "document_ids": [], "tag_ids": [], "tags_changed": True, "list_changed": False,
            }})
            await other_socket.expect_no_event()

        async def rename(target, headers, body, server=native):
            return await server.put(f"{_ROUTE}/{target}", headers=headers, json=body)

        body = {"name": "  Carnet boréal  ", "parent_id": folder["parent_id"], "icon": folder["icon"]}
        expected = await rename(oracle_folder["id"], reference, body, legacy)
        saved = await rename(folder["id"], actor, body)
        assert expected.status_code == saved.status_code == 200, (expected.text, saved.text)
        assert saved.json() == {**expected.json(), "id": folder["id"]}
        assert saved.json() == {**folder, "name": "Carnet boréal"}
        await owner_change()

        async with committed_database.begin() as writer:
            root = DocumentTag(user_id=owner_id, name="Synthetic nested owner", position=5)
            old_root = DocumentTag(user_id=oracle_id, name="Synthetic nested owner", position=5)
            alternative = DocumentTag(user_id=owner_id, name="Synthetic other parent", position=6)
            foreign = DocumentTag(user_id=admin_id, name="Synthetic other's parent")
            retired = DocumentTag(user_id=owner_id, name="Synthetic retired folder",
                                  deleted_at=datetime(2026, 1, 21, tzinfo=timezone.utc))
            writer.add_all([root, old_root, alternative, foreign, retired])
            await writer.flush()
            child = DocumentTag(user_id=owner_id, parent_id=root.id, name="Synthetic current label", position=7, icon=_ICON)
            previous = DocumentTag(user_id=oracle_id, parent_id=old_root.id, name="Synthetic current label", position=7, icon=_ICON)
            writer.add_all([child, previous])
            await writer.flush()
            writer.add(ShareGrant(share_id=child.share_id, user_id=admin_id, can_write=True))
            child_id, previous_id, parent, old_parent = map(str, (child.id, previous.id, root.id, old_root.id))
            other, foreign_id, retired_id, policy = map(str, (alternative.id, foreign.id, retired.id, child.share_id))

        async def projection(identity, name):
            async with committed_database() as db:
                folders = (await db.execute(text("""
                    SELECT t.id::text,t.name,t.icon,t.parent_id::text,t.position,t.share_id::text,t.lock_version,
                           s.global_access,s.group_access,
                           ARRAY(SELECT g.user_id FROM share_grants g WHERE g.share_id=t.share_id AND g.can_write)
                    FROM document_tags t JOIN share_configs s ON s.id=t.share_id WHERE t.id=CAST(:id AS uuid)
                """), {"id": identity})).one()
                assert folders.name == name
                return tuple(folders)[2:]

        before = await projection(child_id, "Synthetic current label")
        expected = await rename(previous_id, reference, {"name": "Synthetic new label", "parent_id": old_parent, "icon": _ICON}, legacy)
        saved = await rename(child_id, actor, {"name": "Synthetic new label", "parent_id": parent, "icon": _ICON})
        assert expected.status_code == saved.status_code == 200, (expected.text, saved.text)
        assert saved.json() == {**expected.json(), "id": child_id, "parent_id": parent}
        assert await projection(child_id, "Synthetic new label") == before
        assert before[0] == _ICON and before[3] == policy and before[-1] == [admin_id]
        await owner_change()

        # A later replay/rename stages a new read of current source, not a
        # snapshot of the old title. Omission still preserves the stored icon.
        again = await rename(child_id, actor, {"name": "Synthetic later label", "parent_id": parent})
        assert again.status_code == 200 and again.json()["icon"] == _ICON
        await owner_change()
        async with committed_database() as db:
            jobs = (await db.execute(text("""
                SELECT payload FROM memory_automation_jobs WHERE kind='document_projection'
                AND idempotency_key LIKE :key ORDER BY idempotency_key
            """), {"key": f"document_projection:{child_id}:rename-folder:%"})).scalars().all()
            assert jobs == [{"identity": child_id, "folder": True}] * 2

        listing = await native.get(_ROUTE, headers=actor)
        assert listing.status_code == 200
        read_again = {item["id"]: item for item in listing.json()["tags"]}
        assert read_again[folder["id"]]["name"] == "Carnet boréal" and read_again[child_id] == again.json()

        for target, headers, status in ((child_id, administrator, 404), (foreign_id, actor, 404),
                                        (retired_id, actor, 404), (str(uuid4()), actor, 404),
                                        (child_id, denied, 403), (child_id, {}, 401)):
            rejected = await rename(target, headers, {"name": "Synthetic prohibited rename", "parent_id": parent, "icon": _ICON})
            assert rejected.status_code == status, rejected.text
        for rejected, status in (
            ({"name": "Synthetic unsupported move", "parent_id": other, "icon": _ICON}, 501),
            ({"name": "Synthetic forbidden move", "parent_id": foreign_id, "icon": _ICON}, 404),
            ({"name": "Synthetic unsafe cycle", "parent_id": child_id, "icon": _ICON}, 422),
            ({"name": "Synthetic unavailable icon edit", "parent_id": parent, "icon": None}, 501),
            ({"name": "   ", "parent_id": parent, "icon": _ICON}, 422),
        ):
            denied_edit = await rename(child_id, actor, rejected)
            assert denied_edit.status_code == status, denied_edit.text
        assert await projection(child_id, "Synthetic later label") == before
        await owner_socket.expect_no_event()
        await other_socket.expect_no_event()

        # A storage fault must leave neither a title update nor any broadcast.
        async with committed_database.begin() as db:
            await db.execute(text("""
                CREATE FUNCTION reject_synthetic_folder_rename() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN
                  IF NEW.payload->>'folder'='true' AND EXISTS (
                    SELECT FROM document_tags WHERE id=(NEW.payload->>'identity')::uuid
                    AND name='Synthetic rollback marker'
                  ) THEN RAISE EXCEPTION 'synthetic rename marker detail'; END IF;
                  RETURN NEW;
                END $$
            """))
            await db.execute(text("CREATE TRIGGER reject_synthetic_folder_rename BEFORE INSERT ON memory_automation_jobs "
                                  "FOR EACH ROW EXECUTE FUNCTION reject_synthetic_folder_rename()"))
        failure = await rename(child_id, actor, {"name": "Synthetic rollback marker", "parent_id": parent, "icon": _ICON})
        assert failure.status_code == 500 and "synthetic rename marker detail" not in failure.text
        assert await projection(child_id, "Synthetic later label") == before
        await owner_socket.expect_no_event()
        async with committed_database.begin() as db:
            await db.execute(delete(RolePrivilege).where(RolePrivilege.role_id == read_role,
                                                        RolePrivilege.privilege_id == read_privilege))
        assert (await rename(child_id, actor, {"name": "Synthetic revoked", "parent_id": parent})).status_code == 403
