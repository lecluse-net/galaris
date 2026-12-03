"""The real Document sharing panel reads and revokes an inherited grant."""

import asyncio
from contextlib import AsyncExitStack
from uuid import UUID

import httpx
import pytest
from sqlalchemy import select, text

from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.socket.tests.test_socket_document import INVALIDATE, LISTENER, UPDATE, document_client, expect_update
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_document_sharing_panel_follows_live_document_and_descendant_access(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic Document sharing fixture 32"
    async with committed_database.begin() as writer:
        edit = (await writer.scalars(select(Privilege).where(Privilege.code == "DOCUMENT_EDIT"))).one()
        role = Role(code="synthetic-document-sharing", privileges=[edit])
        people = [User(email=f"synthetic-document-sharing-{name}@example.com", display_name=f"Synthetic {name}",
                       is_active=True, language="en", hashed_password=encrypt_password(password))
                  for name in ("owner", "reader", "outsider")]
        writer.add_all([role, *people])
        await writer.flush()
        writer.add_all(Assignment(user_id=user.id, role_id=role.id, is_default=True) for user in people)
        owner_id, reader_id, _ = [person.id for person in people]
        emails = [person.email for person in people]

    async def login(client, email):
        response = await client.post("/api/auth/login-json", json={"email": email, "password": password})
        assert response.status_code == 200, response.text
        return {"Authorization": f"Bearer {response.json()['access_token']}"}

    async def create_tree(client, headers):
        docs = []
        for title in ("Synthetic sharing parent", "Synthetic sharing child"):
            created = await client.post("/api/documents", headers=headers, json={
                "title": title, "owner_kind": "user", "owner_id": owner_id,
            })
            assert created.status_code == 201, created.text
            docs.append(UUID(created.json()["id"]))
        parent, child = docs
        async with committed_database.begin() as writer:
            await writer.execute(text("""
                INSERT INTO public.document_nesting (id, user_id, document_id, parent_document_id)
                VALUES(gen_random_uuid(), :user, :child, :parent)
            """), {"user": owner_id, "child": child, "parent": parent})
        return parent, child

    def panel(doc):
        return f"/api/documents/{doc}/sharing"

    def action(doc):
        return f"/api/documents/{doc}/sharing-level"

    def comparable(state):
        return {**state, **{
            key: sorted(state[key], key=lambda entry: (entry["kind"], entry["id"]))
            for key in ("grants", "options", "owner_groups")
        }}

    async def revision_and_grants(*docs):
        async with committed_database() as reader:
            return (await reader.execute(text("""
                SELECT d.id, d.revision, d.lock_version, d.visibility, s.global_access,
                       EXISTS (SELECT FROM public.share_grants g WHERE g.share_id=d.share_id AND g.user_id=:user) AS direct_acl,
                       EXISTS (SELECT FROM public.share_effective_access g WHERE g.share_id=d.share_id AND g.user_id=:user) AS projected_acl
                FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
                WHERE d.id=ANY(CAST(:ids AS uuid[])) ORDER BY array_position(CAST(:ids AS uuid[]),d.id)
            """), {"ids": list(docs), "user": reader_id})).all()

    async with AsyncExitStack() as stack:
        _, endpoint = await stack.enter_async_context(mounted_socket())
        native = await stack.enter_async_context(httpx.AsyncClient(base_url=endpoint, timeout=5, trust_env=False))
        legacy = await stack.enter_async_context(httpx.AsyncClient(
            transport=httpx.ASGITransport(app=app), base_url="http://localhost",
        ))
        owner, reader, outsider = [await login(native, email) for email in emails]
        parent, child = await create_tree(native, owner)
        oracle_parent, oracle_child = await create_tree(legacy, owner)

        oracle = await legacy.get(panel(oracle_parent), headers=owner)
        assert oracle.status_code == 200, oracle.text
        current = await native.get(panel(parent), headers=owner)
        assert current.status_code == 200, current.text
        state = current.json()
        assert comparable(state) == comparable(oracle.json())
        assert state["can_manage"] and state["owner"]["id"] == owner_id
        for headers in (reader, outsider):
            assert (await native.get(panel(parent), headers=headers)).status_code == 404

        await expect_listener(endpoint, LISTENER)
        owner_events, reader_events, outsider_events = [
            await stack.enter_async_context(document_client().connect(endpoint,
                {"token": headers["Authorization"].split()[1], "events": [UPDATE, INVALIDATE]}, ["websocket"]))
            for headers in (owner, reader, outsider)
        ]

        async def anonymous(client):
            assert await asyncio.wait_for(client.events.get(), 3) == (INVALIDATE, {"data": {}})

        def submission(previous, grants):
            return {"level": "private", "can_write": False, "grants": grants,
                    "expected_lock_version": previous["lock_version"]}

        direct = [{"kind": "user", "id": reader_id, "can_write": False}]
        granted = await native.put(action(parent), headers=owner, json=submission(state, direct))
        oracle_granted = await legacy.put(action(oracle_parent), headers=owner, json=submission(oracle.json(), direct))
        assert oracle_granted.status_code == 200, oracle_granted.text
        assert granted.status_code == 200, granted.text
        assert comparable(granted.json()) == comparable(oracle_granted.json())
        for client in (owner_events, reader_events):
            await expect_update(client, parent, owner_id, granted.json()["lock_version"])
            await anonymous(client)
        await anonymous(outsider_events)
        await outsider_events.expect_no_event()

        inherited = await revision_and_grants(parent, child)
        assert all(row.revision == 1 and row.direct_acl and row.projected_acl and row.visibility == "shared" for row in inherited)
        for native_id, oracle_id in ((parent, oracle_parent), (child, oracle_child)):
            view = await native.get(panel(native_id), headers=reader)
            reference = await legacy.get(panel(oracle_id), headers=reader)
            assert view.status_code == reference.status_code == 200
            assert comparable(view.json()) == comparable(reference.json())
            assert not view.json()["can_manage"] and view.json()["options"] == []
            assert (await native.get(f"/api/documents/{native_id}", headers=reader)).status_code == 200
            assert (await native.get(panel(native_id), headers=outsider)).status_code == 404
        assert (await native.put(action(parent), headers=reader, json=submission(granted.json(), []))).status_code == 403
        assert (await native.put(action(parent), headers=owner, json=submission(state, []))).status_code == 409
        assert await revision_and_grants(parent, child) == inherited

        # Re-saving the inherited recipient on the child must not promote it to
        # an own grant. Then a parent revocation must still remove both policies.
        child_state = (await native.get(panel(child), headers=owner)).json()
        oracle_child_state = (await legacy.get(panel(oracle_child), headers=owner)).json()
        retained = await native.put(action(child), headers=owner, json=submission(child_state, direct))
        oracle_retained = await legacy.put(action(oracle_child), headers=owner, json=submission(oracle_child_state, direct))
        assert retained.status_code == oracle_retained.status_code == 200
        assert comparable(retained.json()) == comparable(oracle_retained.json())
        for client in (owner_events, reader_events):
            await expect_update(client, child, owner_id, retained.json()["lock_version"])
            await anonymous(client)
        await anonymous(outsider_events)

        # If projecting the descendant fails, neither the root revocation nor
        # any notification may escape the transaction.
        before_revoke = await revision_and_grants(parent, child)
        async with committed_database.begin() as writer:
            await writer.execute(text(f"""
                ALTER TABLE public.documents ADD CONSTRAINT fixture_fail_child_revocation
                CHECK (id <> '{child}'::uuid OR visibility <> 'private') NOT VALID
            """))
        try:
            failed = await native.put(action(parent), headers=owner, json=submission(granted.json(), []))
            assert failed.status_code == 500, failed.text
            assert await revision_and_grants(parent, child) == before_revoke
            assert (await native.get(panel(child), headers=reader)).status_code == 200
            await asyncio.gather(*(client.expect_no_event() for client in (owner_events, reader_events, outsider_events)))
        finally:
            async with committed_database.begin() as writer:
                await writer.execute(text("ALTER TABLE public.documents DROP CONSTRAINT fixture_fail_child_revocation"))

        revoked = await native.put(action(parent), headers=owner, json=submission(granted.json(), []))
        oracle_revoked = await legacy.put(action(oracle_parent), headers=owner, json=submission(oracle_granted.json(), []))
        assert revoked.status_code == oracle_revoked.status_code == 200
        assert comparable(revoked.json()) == comparable(oracle_revoked.json())
        await expect_update(owner_events, parent, owner_id, revoked.json()["lock_version"])
        for client in (owner_events, reader_events, outsider_events):
            await anonymous(client)
        await reader_events.expect_no_event()
        await outsider_events.expect_no_event()
        assert all(row.revision == 1 and not row.direct_acl and not row.projected_acl and row.visibility == "private"
                   for row in await revision_and_grants(parent, child))
        for native_id, oracle_id in ((parent, oracle_parent), (child, oracle_child)):
            assert (await native.get(panel(native_id), headers=reader)).status_code == 404
            assert (await legacy.get(panel(oracle_id), headers=reader)).status_code == 404
            assert (await native.get(f"/api/documents/{native_id}", headers=reader)).status_code == 403

        # A public read level is independent of explicit recipients. Exercise
        # the same panel control and both directions, including the outsider.
        public = await native.put(action(parent), headers=owner,
            json={**submission(revoked.json(), []), "level": "public"})
        oracle_public = await legacy.put(action(oracle_parent), headers=owner,
            json={**submission(oracle_revoked.json(), []), "level": "public"})
        assert public.status_code == oracle_public.status_code == 200
        assert comparable(public.json()) == comparable(oracle_public.json())
        assert public.json()["level"] == "public" and not public.json()["can_write"]
        for client in (owner_events, reader_events, outsider_events):
            await expect_update(client, parent, owner_id, public.json()["lock_version"])
            await anonymous(client)
        for native_id, oracle_id in ((parent, oracle_parent), (child, oracle_child)):
            view = await native.get(panel(native_id), headers=outsider)
            reference = await legacy.get(panel(oracle_id), headers=outsider)
            assert view.status_code == reference.status_code == 200
            assert comparable(view.json()) == comparable(reference.json())
            assert not view.json()["can_manage"]
        assert all(row.global_access == 1 and not row.direct_acl and row.projected_acl
                   for row in await revision_and_grants(parent, child))
        private = await native.put(action(parent), headers=owner, json=submission(public.json(), []))
        oracle_private = await legacy.put(action(oracle_parent), headers=owner, json=submission(oracle_public.json(), []))
        assert private.status_code == oracle_private.status_code == 200
        assert comparable(private.json()) == comparable(oracle_private.json())
        await expect_update(owner_events, parent, owner_id, private.json()["lock_version"])
        for client in (owner_events, reader_events, outsider_events):
            await anonymous(client)
        assert (await native.get(panel(child), headers=outsider)).status_code == 404
