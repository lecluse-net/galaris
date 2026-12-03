"""A Chat room may use a Document only with both independent live rights."""

import asyncio
from datetime import datetime, timezone
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, func, select, text, update

from app.agent import Agent, AgentTeamModel
from app.chat.tests.test_native_facade import _scope
from app.document import Document
from app.messenger.models import Room
from app.share import ShareEffectiveAccess, ShareGrant
from core.authorize import Assignment, Privilege, Role
from core.database import lock_resource_sharing
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.team import TeamModel, TeamUserModel
from core.user import create_access_token


@pytest.mark.asyncio
async def test_chat_document_keeps_human_and_chosen_agent_rights_independent(
    committed_database, monkeypatch,
):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    async with committed_database.begin() as writer:
        target, peer, requester = await _scope(writer)
        requester.language = "en"
        key = uuid4().hex[:8]
        support = Agent(user_id=requester.id, title_id=target.title_id,
                        code=f"synthetic-doc-support-{key}", first_name="Support", last_name="Reader")
        retired = Agent(user_id=requester.id, title_id=target.title_id, deleted_at=datetime.now(timezone.utc),
                        code=f"synthetic-doc-retired-{key}", first_name="Retired", last_name="Reader")
        dialogue = TeamModel(name=f"Synthetic dialogue {key}")
        team_grant = TeamModel(name=f"Synthetic explicit ACL {key}")
        owner_team = TeamModel(name=f"Synthetic inherited ACL {key}")
        privileges = {p.code: p for p in (await writer.scalars(select(Privilege).where(Privilege.code.in_(
            ["CHAT_MANAGE", "DOCUMENT_ACCESS", "AGENT_MANAGE_ALL"],
        )))).all()}
        local = Role(code=f"synthetic-doc-chat-{key}", privileges=[privileges["CHAT_MANAGE"], privileges["DOCUMENT_ACCESS"]])
        global_role = Role(code=f"synthetic-doc-global-{key}", privileges=list(privileges.values()))
        writer.add_all([support, retired, dialogue, team_grant, owner_team, local, global_role])
        await writer.flush()
        writer.add_all([
            Assignment(user_id=requester.id, role_id=local.id, is_default=True),
            Assignment(user_id=requester.id, role_id=global_role.id),
            TeamUserModel(team_id=dialogue.id, user_id=requester.id),
            TeamUserModel(team_id=owner_team.id, user_id=requester.id),
            TeamUserModel(team_id=owner_team.id, user_id=peer.id),
            AgentTeamModel(team_id=dialogue.id, agent_id=target.id),
            AgentTeamModel(team_id=team_grant.id, agent_id=target.id),
            AgentTeamModel(team_id=owner_team.id, agent_id=target.id),
        ])

        def doc(name, *, owner=peer.id, flavor="text", deleted=False, grouped=False):
            json_document = flavor in {"data", "dataset"}
            return Document(title=name, provider_code="native", resource_id=str(uuid4()), owner_user_id=owner,
                            document_format=flavor, content="{}" if json_document else "<p>Synthetic</p>",
                            media_type="application/json" if json_document else "text/html",
                            content_hash="synthetic", group_access=int(grouped),
                            deleted_at=datetime.now(timezone.utc) if deleted else None)

        mine = doc("Human-owned without target", owner=requester.id)
        target_only = doc("Target-only access", flavor="html")
        data = doc("Canonical Data via two agents", flavor="data")
        explicit = doc("Team granted read")
        inherited = doc("Legacy owner-group access", grouped=True)
        old = doc("Historical Dataset format", flavor="dataset", owner=requester.id)
        archived = doc("Archived HTML", flavor="html", deleted=True, owner=requester.id)
        writer.add_all([mine, target_only, data, explicit, inherited, old, archived])
        await writer.flush()
        writer.add_all([
            ShareGrant(share_id=doc_item.share_id, agent_id=target.id)
            for doc_item in (target_only, data, old, archived)
        ])
        writer.add_all([
            ShareGrant(share_id=target_only.share_id, agent_id=retired.id),
            ShareGrant(share_id=data.share_id, agent_id=support.id),
            ShareGrant(share_id=explicit.share_id, user_id=requester.id),
            ShareGrant(share_id=explicit.share_id, team_id=team_grant.id),
            # A stale materialized beneficiary is never current authority.
            ShareEffectiveAccess(share_id=target_only.share_id, user_id=requester.id, can_write=False),
        ])

        def headers(role):
            token = create_access_token({"sub": requester.email, "user_id": requester.id,
                                         "auth_version": requester.auth_version, "role_id": role.id})
            return {"Authorization": f"Bearer {token}"}

        ordinary, unrestricted = headers(local), headers(global_role)
        explicit_team_id, support_id, target_id = team_grant.id, support.id, target.id

    agent_denied = "The conversation agent cannot read this document."
    human_denied = "Document access denied."
    not_found = "Document not found."
    path = "/api/chat/rooms"
    async with (_standalone(settings.POSTGRES_DB) as native,
                httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy):
        async def open_room(client, document, headers=ordinary):
            return await client.post(path, headers=headers,
                                     json={"agent_id": target_id, "document_id": str(document.id),
                                           "label": "Synthetic ACL probe"})

        async def count_rooms():
            async with committed_database() as reader:
                return await reader.scalar(select(func.count()).select_from(Room))

        async def same(document, status, detail=None, headers=ordinary):
            before = await count_rooms()
            old_result = await open_room(legacy, document, headers)
            assert old_result.status_code == status, old_result.text
            native_result = await open_room(native, document, headers)
            assert native_result.status_code == status, native_result.text
            if detail is not None:
                assert native_result.json() == old_result.json() == {"detail": detail}
                assert await count_rooms() == before
            else:
                assert native_result.json()["agent_id"] == old_result.json()["agent_id"] == target_id
                assert native_result.json()["id"] != old_result.json()["id"]
                assert await count_rooms() == before + 2

        await same(mine, 403, agent_denied)
        await same(target_only, 403, human_denied)
        await same(target_only, 201, headers=unrestricted)
        await same(data, 201)
        await same(explicit, 201)
        await same(inherited, 201)
        await same(old, 404, not_found)
        await same(archived, 404, not_found)

        async with committed_database.begin() as writer:
            await lock_resource_sharing(writer)
            await writer.execute(delete(ShareGrant).where(ShareGrant.share_id == data.share_id,
                                                          ShareGrant.agent_id == support_id))
        await same(data, 403, human_denied)

        # A concurrent team edit holding the exclusive sharing fence must be
        # observed before deciding, even using the same bearer as above.
        before = await count_rooms()
        request = None
        try:
            async with committed_database.begin() as writer:
                await lock_resource_sharing(writer)
                await writer.execute(update(TeamModel).where(TeamModel.id == explicit_team_id)
                                     .values(deleted_at=datetime.now(timezone.utc)))
                request = asyncio.create_task(open_room(native, explicit))
                async with asyncio.timeout(3):
                    while not await writer.scalar(text("""
                        SELECT EXISTS (SELECT FROM pg_catalog.pg_locks
                        WHERE locktype='advisory' AND classid=1195656264 AND objid=0
                          AND database=(SELECT oid FROM pg_database WHERE datname=current_database())
                          AND NOT granted)
                    """)):
                        assert not request.done(), "room admission bypassed the sharing fence"
                        await asyncio.sleep(.01)
            result = await request
            assert result.status_code == 403 and result.json() == {"detail": agent_denied}
            assert await count_rooms() == before
            await same(explicit, 403, agent_denied)
        finally:
            if request is not None and not request.done():
                request.cancel()
                await asyncio.gather(request, return_exceptions=True)
