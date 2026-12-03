"""Create and reread the same personal folder commands the Library sends."""

import asyncio
from contextlib import AsyncExitStack
from datetime import datetime, timezone
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import delete, select, text

from app.document.models import DocumentTag, DocumentTagAssignment
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.socket.tests.test_socket_document import LISTENER, document_client
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user.models import User
from core.user.user_service import encrypt_password


_ROUTE = "/api/documents/tags"
_EVENT = "document.classification"
_PASSWORD = "Synthetic folder creation qualification password"


@pytest.mark.asyncio
async def test_personal_folder_creation_matches_the_library_and_commits_its_private_notification(
    committed_database, monkeypatch,
):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    async with committed_database.begin() as writer:
        codes = ("DOCUMENT_ACCESS", "DOCUMENT_EDIT", "SERVICE_ACCESS")
        privileges = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        roles = [Role(code=f"synthetic-create-folder-{code.lower()}", privileges=[privileges[code]]) for code in codes]
        password = encrypt_password(_PASSWORD)
        people = [User(email=f"synthetic-create-folder-{kind}@example.com", hashed_password=password, is_active=True)
                  for kind in ("owner", "oracle", "outside", "blocked")]
        owner, oracle, outside, blocked = people
        writer.add_all([*roles, *people])
        await writer.flush()
        writer.add_all(Assignment(user_id=user.id, role_id=role.id, is_default=True)
                       for user, role in zip(people, (roles[0], roles[0], roles[1], roles[2]), strict=True))
        roots = [DocumentTag(user_id=user.id, name="Synthetic original folder", icon="folder-open:iris", position=4)
                 for user in (owner, oracle, outside)]
        retired = DocumentTag(user_id=owner.id, name="Synthetic retired folder", position=8,
                              deleted_at=datetime(2026, 1, 21, tzinfo=timezone.utc))
        writer.add_all([*roots, retired])
        await writer.flush()
        retired_id = str(retired.id)
        root_id, oracle_root, foreign_root = [str(root.id) for root in roots]
        owner_id, oracle_id, outside_id = owner.id, oracle.id, outside.id
        role_id, read_id = roles[0].id, privileges[codes[0]].id

    def public(receipt):
        return {key: value for key, value in receipt.items() if key not in ("id", "parent_id")}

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

        owner_headers, oracle_headers, outside_headers, blocked_headers = [await token_for(user) for user in people]
        await expect_listener(endpoint, LISTENER)
        connections = [document_client(), document_client()]
        for client, headers in zip(connections, (owner_headers, outside_headers), strict=True):
            client.socket.on(_EVENT, lambda payload, client=client: client.events.put_nowait((_EVENT, payload)))
            await stack.enter_async_context(client.connect(endpoint, {
                "token": headers["Authorization"].split()[1], "events": [_EVENT],
            }, ["websocket"]))
        owner_socket, outside_socket = connections

        async def same_create(body, oracle_body=None):
            old = await legacy.post(_ROUTE, json=body if oracle_body is None else oracle_body, headers=oracle_headers)
            new = await native.post(_ROUTE, json=body, headers=owner_headers)
            assert old.status_code == new.status_code == 200, (old.text, new.text)
            assert public(old.json()) == public(new.json()), (old.json(), new.json())
            assert new.headers["cache-control"] == "private, no-store"
            return new.json()

        async def owner_change():
            assert await asyncio.wait_for(owner_socket.events.get(), 3) == (_EVENT, {"data": {
                "user_id": owner_id, "document_ids": [], "tag_ids": [], "tags_changed": True, "list_changed": False,
            }})

        # This is the exact body sent by the Create folder button, without an icon.
        folder = await same_create({"name": "  Dossier boréal  ", "parent_id": None})
        assert folder["name"] == "Dossier boréal" and folder["position"] == 5 and folder["icon"] is None
        assert folder["memory_item_id"] is None, "Graph projection is optional and not yet materialized"
        await owner_change()
        await outside_socket.expect_no_event()

        async with committed_database.begin() as writer:
            for user, root in ((owner_id, root_id), (oracle_id, oracle_root)):
                # Positions for assigned documents and sibling folders share
                # the same range, even before an editor loads their contents.
                identity = await writer.scalar(text("""
                    WITH share AS (INSERT INTO share_configs(id,resource_kind)
                      VALUES(gen_random_uuid(),'document') RETURNING id)
                    INSERT INTO documents(id,owner_user_id,share_id,share_kind,title,provider_code,resource_id,content_hash)
                    SELECT gen_random_uuid(),:user,id,'document','Synthetic placement sentinel','native',gen_random_uuid()::text,repeat('0',64)
                    FROM share RETURNING id
                """), {"user": user})
                writer.add(DocumentTagAssignment(tag_id=UUID(root), document_id=identity, position=9))
                writer.add(DocumentTag(user_id=user, parent_id=UUID(root), position=3, name="Synthetic sibling"))
        child = await same_create({"name": "Sous-dossier synthétique", "parent_id": root_id},
                                  {"name": "Sous-dossier synthétique", "parent_id": oracle_root})
        assert child["parent_id"] == root_id and child["position"] == 10 and child["icon"] == "folder:iris"
        await owner_change()
        await outside_socket.expect_no_event()
        cleared = await same_create({"name": "Explicitly neutral", "parent_id": root_id, "icon": None},
                                    {"name": "Explicitly neutral", "parent_id": oracle_root, "icon": None})
        assert cleared["icon"] is None and cleared["position"] == 11
        await owner_change()
        explicit = await same_create({"name": "Explicit palette", "parent_id": root_id, "icon": "folder:green"},
                                     {"name": "Explicit palette", "parent_id": oracle_root, "icon": "folder:green"})
        assert explicit["icon"] == "folder:green" and explicit["position"] == 12
        await owner_change()

        results = await asyncio.gather(*(native.post(_ROUTE, headers=owner_headers,
             json={"name": f"Synthetic concurrent folder {index}", "parent_id": root_id}) for index in (1, 2)))
        assert all(result.status_code == 200 for result in results)
        assert {result.json()["position"] for result in results} == {13, 14}
        # Two distinct transactions publish two committed owner wakeups.
        await owner_change()
        await owner_change()

        attached = await native.get(_ROUTE, headers=owner_headers)
        assert attached.status_code == 200, attached.text
        returned = {item["id"]: item for item in attached.json()["tags"]}
        assert returned[child["id"]] == child and folder["id"] in returned and foreign_root not in returned
        foreign = await native.get(_ROUTE, headers=outside_headers)
        assert foreign.status_code == 200 and foreign.json()["user_id"] == outside_id
        assert [tag["id"] for tag in foreign.json()["tags"]] == [foreign_root]
        await outside_socket.expect_no_event()

        async with committed_database() as db:
            result = (await db.execute(text("""
                SELECT s.resource_kind,s.global_access,s.group_access,j.payload
                FROM document_tags t JOIN share_configs s ON s.id=t.share_id
                JOIN memory_automation_jobs j ON j.idempotency_key=:job_key
                WHERE t.id=CAST(:id AS uuid) AND j.kind='document_projection'
            """), {"id": child["id"], "job_key": f"document_projection:{child['id']}:create-folder"})).one()
            assert tuple(result) == ("document", 0, 0, {"identity": child["id"], "folder": True})

        for parent_id in (foreign_root, retired_id, str(uuid4())):
            body = {"name": "Synthetic forbidden folder", "parent_id": parent_id}
            replies = [await client.post(_ROUTE, json=body, headers=owner_headers) for client in (legacy, native)]
            assert all(reply.status_code == 404 and reply.json() == {"detail": "Tag not found"} for reply in replies)
        for headers, status in (({}, 401), (blocked_headers, 403)):
            replies = [await client.post(_ROUTE, json={"name": "Synthetic denied"}, headers=headers)
                       for client in (legacy, native)]
            assert all(reply.status_code == status for reply in replies)
        assert (await native.post(_ROUTE, json={"name": "  "}, headers=owner_headers)).status_code == 422
        assert (await native.post(_ROUTE, json={"name": "Synthetic unported icon", "icon": "emoji:1F680"},
                                  headers=owner_headers)).status_code == 501

        async with committed_database.begin() as db:
            await db.execute(text("""
                CREATE FUNCTION reject_synthetic_folder_projection() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN
                  IF NEW.payload->>'folder'='true' AND EXISTS (
                    SELECT 1 FROM document_tags WHERE id=(NEW.payload->>'identity')::uuid
                    AND name='Synthetic rollback marker'
                  ) THEN RAISE EXCEPTION 'synthetic rollback marker detail'; END IF;
                  RETURN NEW;
                END $$
            """))
            await db.execute(text("CREATE TRIGGER reject_synthetic_folder_projection BEFORE INSERT ON memory_automation_jobs "
                                  "FOR EACH ROW EXECUTE FUNCTION reject_synthetic_folder_projection()"))
            shares = await db.scalar(text("SELECT count(*) FROM share_configs WHERE created_by=:id"), {"id": owner_id})
        failed = await native.post(_ROUTE, headers=owner_headers, json={"name": "Synthetic rollback marker"})
        assert failed.status_code == 500 and "synthetic rollback marker detail" not in failed.text
        await owner_socket.expect_no_event()
        async with committed_database.begin() as db:
            assert await db.scalar(select(DocumentTag.id).where(DocumentTag.name == "Synthetic rollback marker")) is None
            assert shares == await db.scalar(text("SELECT count(*) FROM share_configs WHERE created_by=:id"), {"id": owner_id})
            await db.execute(delete(RolePrivilege).where(RolePrivilege.role_id == role_id, RolePrivilege.privilege_id == read_id))
        assert (await native.post(_ROUTE, headers=owner_headers, json={"name": "Synthetic revoked"})).status_code == 403
