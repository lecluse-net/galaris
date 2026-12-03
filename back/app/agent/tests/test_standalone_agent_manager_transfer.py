"""Transfer a placed internal Agent through PUT and exercise live authority."""

import asyncio
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import select, text

from app.agent import AgentManagementScope
from app.agent.management_scope import management_scope_for
from app.agent.models import Agent
from app.connection import Connection
from app.document import Document, document_nesting, document_sharing, document_tags
from app.document import resource_service as documents
from app.document.access import human_document_access
from app.document.schemas import DocumentItemCreate, DocumentPayload, DocumentSharingUpdate, DocumentTagWrite
from app.document.tests.test_sharing_inheritance import rule
from app.services import ServiceModel
from app.services.authorization import AuthorizationAction, AuthorizationClosed, AuthorizationRequired, answer_action, claim_action
from app.services.authorization_models import ActionAuthorization
from app.share import ShareEffectiveAccess
from app.skill import AgentSkill
from core.authorize import Privilege, Role, RolePrivilege
from core.database import get_db_session
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import runtime_settings
from core.settings import settings
from core.user.models import User

from .test_standalone_agent_create import EDITORIAL, URL, login, setup


async def inherit_document(agent, owner, reader):
    async with get_db_session() as db:
        scope = AgentManagementScope(user_id=owner, agent_ids=frozenset({agent}))
        root = await document_tags.write_tag(owner, DocumentTagWrite(name="Synthetic old manager folder"))
        sub = await document_tags.write_tag(owner, DocumentTagWrite(name="Synthetic nested folder", parent_id=root.id))
        parent, _ = await documents.create_item(DocumentItemCreate(
            owner_agent_id=agent, title="Synthetic Agent parent", node_kind="document",
            payload=DocumentPayload(text="<p>Parent</p>"),
        ))
        child, _ = await documents.create_item(DocumentItemCreate(
            owner_agent_id=agent, title="Synthetic Agent child", node_kind="document",
            payload=DocumentPayload(text="<p>Child</p>"),
        ))
        await document_sharing.update_sharing(child.id, DocumentSharingUpdate(
            kind="user", id=reader, can_write=False, expected_lock_version=child.lock_version,
        ), scope)
        await document_tags.move_document(scope, parent.id, sub.id)
        await document_nesting.move(scope, child.id, parent.id)
        await rule(root, scope, [("user", reader, True)])
        await db.flush()
        return child.id, child.share_id


@pytest.mark.asyncio
@pytest.mark.parametrize("runtime", ("fastapi", "native"))
async def test_transfer_internal_agent_manager_with_placed_documents(runtime, committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "en")
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    actors, title, _profile, _public, _private = await setup(committed_database)
    owner, recipient = actors["local"][1], actors["reader"][1]
    async with committed_database.begin() as writer:
        reader = User(email="synthetic-document-inheritance@example.com", hashed_password="unused", is_active=True)
        writer.add(reader)
        await writer.flush()
        acl_reader = reader.id
        edit = await writer.scalar(select(Privilege.id).where(Privilege.code == "AGENT_EDIT"))
        review = await writer.scalar(select(Privilege.id).where(Privilege.code == "PERMISSION_DECIDE"))
        local_role = await writer.scalar(select(Role.id).where(Role.code == "synthetic-agent-create-local"))
        recipient_role = await writer.scalar(select(Role.id).where(Role.code == "synthetic-agent-create-reader"))
        assert edit and review and local_role and recipient_role
        writer.add_all([RolePrivilege(role_id=local_role, privilege_id=review),
                        RolePrivilege(role_id=recipient_role, privilege_id=edit)])

    legacy = httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                               base_url="http://localhost")
    async with _standalone(settings.POSTGRES_DB) as native, legacy:
        client = legacy if runtime == "fastapi" else native
        before_headers = await login(client, actors["local"][0])
        global_headers = await login(client, actors["global"][0])
        after_headers = await login(client, actors["reader"][0])
        created = await native.post(URL, headers=await login(native, actors["local"][0]), json={
            "title_id": title, "code": "existing-placed-internal", "first_name": "Before transfer",
            "agent_driver": "internal",
        })
        assert created.status_code == 201, created.text
        agent = created.json()["id"]
        path = f"{URL}/{agent}"
        child, share = await inherit_document(agent, owner, acl_reader)

        async def verify(*, manager, version, writable):
            async with get_db_session() as db:
                row = await db.get(Agent, agent)
                assert row and row.user_id == manager and row.authorization_version == version
                assert row.code == "existing-placed-internal"
                item = await db.get(Document, child)
                assert item and item.owner_agent_id == agent
                inherited = await db.scalar(select(ShareEffectiveAccess.can_write).where(
                    ShareEffectiveAccess.share_id == share, ShareEffectiveAccess.user_id == acl_reader))
                assert inherited is writable
                access = await human_document_access(item, acl_reader)
                assert access.can_read and access.can_write is writable
                other = recipient if manager == owner else owner
                managed_user, former_user = await db.get(User, manager), await db.get(User, other)
                assert managed_user and former_user
                managed = await management_scope_for(managed_user, db)
                former = await management_scope_for(former_user, db)
                assert await document_sharing.document_actor(child, managed, write=True) == agent
                with pytest.raises(documents.DocumentNotFoundError):
                    await document_sharing.document_actor(child, former, write=True)

        await verify(manager=owner, version=0, writable=True)
        async with get_db_session() as db:
            service, connection = (await db.execute(
                select(ServiceModel.id, Connection.id).join(Connection, Connection.service_id == ServiceModel.id)
                .where(ServiceModel.code == "file_sharing", Connection.agent_id == agent),
            )).one()
        action = AuthorizationAction(
            agent_id=agent, runtime="internal", context_key="principal:synthetic-manager-transfer",
            callback_key=str(uuid4()), name="file_create", service_id=service, connection_id=connection,
            arguments={"path": "data://", "name": "Never created", "content": "{}"}, configuration={},
        )
        with pytest.raises(AuthorizationRequired) as required:
            await claim_action(action)
        old_request = required.value.request_id
        async with get_db_session():
            assert await answer_action(old_request, user_id=owner, approved=True)

        denied = await client.put(path, headers=before_headers, json={"user_id": recipient})
        assert denied.status_code == 403, denied.text
        inactive = await client.put(path, headers=global_headers, json={"user_id": actors["inactive"][1]})
        assert inactive.status_code == 400, inactive.text
        await verify(manager=owner, version=0, writable=True)

        # Two deliveries of the same transfer are allowed; its identity
        # generation changes only once under the original sharing fence.
        payload = {"user_id": recipient, "first_name": "After transfer"}
        responses = await asyncio.gather(*(
            client.put(path, headers={**global_headers, **EDITORIAL}, json=payload) for _ in range(2)
        ))
        assert all(response.status_code == 200 for response in responses), [response.text for response in responses]
        assert all(response.json()["user_id"] == recipient for response in responses)
        await verify(manager=recipient, version=1, writable=False)
        # Try the previously approved operation while the current manager is
        # different. The owning gate invalidates it before any dispatch.
        with pytest.raises(AuthorizationClosed, match="invalidated"):
            await claim_action(action)
        assert (await client.get(path, headers=before_headers)).status_code == 404
        assert (await client.put(path, headers=before_headers, json={"first_name": "Stale editor"})).status_code == 403
        new_view = await client.get(path, headers=after_headers)
        assert new_view.status_code == 200 and new_view.json()["is_owner"] is True
        new_edit = await client.put(path, headers=after_headers,
                                    json={"user_id": recipient, "job_title": "Edited by the current manager"})
        assert new_edit.status_code == 200, new_edit.text
        await verify(manager=recipient, version=1, writable=False)

        if runtime == "native":
            # Services claims lock the Agent before their human approver.
            # A true transfer releases its own locks instead of waiting in
            # that opposing order. Ordinary concurrent edits still wait.
            async with committed_database.begin() as held:
                await held.execute(text("SELECT id FROM agents WHERE id=:agent FOR NO KEY UPDATE"),
                                   {"agent": agent})
                busy = await client.put(path, headers=global_headers, json={"user_id": owner})
                assert busy.status_code == 409 and "Retry the manager transfer" in busy.text, busy.text
            await verify(manager=recipient, version=1, writable=False)

        # A browser bearer retains authentication but cannot supply a
        # management grant revoked after the session was issued.
        async with committed_database.begin() as db:
            global_role = await db.scalar(select(Role.id).where(Role.code == "synthetic-agent-create-global"))
            manage = await db.scalar(select(Privilege.id).where(Privilege.code == "AGENT_MANAGE_ALL"))
            assert global_role and manage
            grant = await db.get(RolePrivilege, (global_role, manage))
            assert grant
            await db.delete(grant)
        forbidden = await client.put(path, headers=global_headers, json={"user_id": owner})
        assert forbidden.status_code == 403, forbidden.text
        await verify(manager=recipient, version=1, writable=False)

        # Pause just after the reverse transfer has already republished
        # inherited rights. A projection failure must cancel both changes.
        async with committed_database.begin() as db:
            db.add(RolePrivilege(role_id=global_role, privilege_id=manage))
            matrix_row = await db.scalar(select(AgentSkill).where(AgentSkill.agent_id == agent).limit(1))
            assert matrix_row
            await db.delete(matrix_row)
            await db.execute(text("CREATE SEQUENCE synthetic_manager_transfer_fault"))
            await db.execute(text("""
                CREATE FUNCTION reject_manager_transfer_after_acl() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN
                    IF EXISTS (SELECT FROM agents WHERE id=NEW.agent_id AND id::text=TG_ARGV[0]
                                  AND user_id::text=TG_ARGV[1] AND authorization_version=2)
                       AND EXISTS (SELECT FROM share_effective_access WHERE share_id::text=TG_ARGV[2]
                                      AND user_id::text=TG_ARGV[3] AND can_write) THEN
                        PERFORM nextval('synthetic_manager_transfer_fault');
                        RAISE EXCEPTION 'synthetic abort after recalculating manager Document rights';
                    END IF;
                    RETURN NEW;
                END $$
                """))
            await db.execute(text("CREATE TRIGGER break_manager_transfer BEFORE INSERT ON agent_skills "
                f"FOR EACH ROW EXECUTE FUNCTION reject_manager_transfer_after_acl('{agent}','{owner}','{share}','{acl_reader}')"))
        failed = await client.put(path, headers=global_headers, json={"user_id": owner, "job_title": "Do not publish"})
        assert failed.status_code == 500, failed.text
        assert "synthetic abort" not in failed.text
        await verify(manager=recipient, version=1, writable=False)
        assert (await client.get(path, headers=after_headers)).json() == new_edit.json()
        async with committed_database.begin() as db:
            assert await db.scalar(text("SELECT is_called FROM synthetic_manager_transfer_fault"))
            await db.execute(text("DROP TRIGGER break_manager_transfer ON agent_skills"))
        restored = await client.put(path, headers=global_headers, json={"user_id": owner})
        assert restored.status_code == 200, restored.text
        await verify(manager=owner, version=2, writable=True)
        assert (await client.get(path, headers=after_headers)).status_code == 404
        assert (await client.get(path, headers=before_headers)).status_code == 200
        # Returning to the original human does not reopen the invalidated
        # approval or rewind its authority generation.
        with pytest.raises(AuthorizationClosed, match="invalidated"):
            await claim_action(action)
        async with get_db_session() as db:
            stale = await db.get(ActionAuthorization, old_request)
            assert stale and stale.status == "invalidated" and stale.policy_version == 0
            assert stale.encrypted_arguments is None
