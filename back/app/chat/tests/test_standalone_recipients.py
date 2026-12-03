"""Compare the native new-room catalogue with the Python HTTP contract."""

from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, func, select, update

from app.agent.models import Agent, AgentTeam
from app.chat.tests.test_native_facade import _scope
from app.connection import Connection
from app.connection.models import ConnectionParam
from app.document import Document
from app.messenger.models import MessengerUser, Room, RoomUser
from app.services import ServiceModel
from app.share import ShareGrant
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import Param, runtime_settings
from core.settings import settings
from core.team import TeamModel, TeamUserModel
from core.user.models import User
from core.user.user_service import encrypt_password

PATH = "/api/chat/recipients"
PASSWORD = "Synthetic recipient inspection 32"


@pytest.mark.asyncio
async def test_native_recipient_catalogue_keeps_selected_role_and_document_scope(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "MESSENGER_ENABLED_CHANNELS", '["internal"]')
    async with committed_database.begin() as writer:
        await writer.merge(Param(name="MESSENGER_ENABLED_CHANNELS", value='["internal"]'))
        base, owner, outsider = await _scope(writer)
        base.first_name, base.last_name = "Orchard", "Cedar%_"
        tool = (await writer.scalars(select(ServiceModel).where(ServiceModel.code == "chat"))).one()
        original_connection = (await writer.scalars(select(Connection).where(Connection.agent_id == base.id))).one()
        team = TeamModel(name="Synthetic orchard recipients")
        role_codes = ("CHAT_ACCESS", "DOCUMENT_ACCESS", "AGENT_MANAGE_ALL")
        privileges = {g.code: g for g in await writer.scalars(select(Privilege).where(Privilege.code.in_(role_codes)))}

        def role(name, *codes):
            return Role(code=f"fixture-recipients-{name}", privileges=[privileges[code] for code in codes])

        regular = role("regular", "CHAT_ACCESS", "DOCUMENT_ACCESS")
        global_role = role("global", *role_codes)
        blocked_role = role("blocked", "DOCUMENT_ACCESS")
        plain_role = role("chat-only", "CHAT_ACCESS")
        passhash = encrypt_password(PASSWORD)
        owner.email = "synthetic-recipients-owner@example.com"
        outsider.email = "synthetic-recipients-outsider@example.com"
        owner.hashed_password = outsider.hashed_password = passhash
        empty, blocked, plain = [
            User(email=f"synthetic-recipients-{name}@example.com", is_active=True, hashed_password=passhash)
            for name in ("empty", "blocked", "chat-only")
        ]
        writer.add_all([team, regular, global_role, blocked_role, plain_role, empty, blocked, plain])
        await writer.flush()
        writer.add_all(Assignment(user_id=user.id, role_id=assigned.id, is_default=(assigned != global_role))
                       for user, assigned in ((owner, regular), (owner, global_role), (outsider, regular),
                                              (empty, regular), (blocked, blocked_role), (plain, plain_role)))

        others = [
            Agent(user_id=manager.id, title_id=base.title_id, first_name="Orchard", last_name=last,
                  code=f"synthetic-recipients-{last.lower()}", agent_driver="internal")
            for manager, last in (
                (owner, "CedarXX"), (outsider, "Grove"), (outsider, "Pine"),
                (owner, "Inactive"), (owner, "Disabled"), (owner, "Gone"),
            )
        ]
        writer.add_all(others)
        await writer.flush()
        cedar, grove, pine, inactive, disabled, gone = others
        writer.add_all([AgentTeam(agent_id=grove.id, team_id=team.id), TeamUserModel(user_id=owner.id, team_id=team.id)])
        connections = [Connection(service_id=tool.id, agent_id=agent.id, active=agent != inactive) for agent in others]
        writer.add_all(connections)
        await writer.flush()
        writer.add(ConnectionParam(connection_id=connections[4].id, param_name="chat.channel_enabled", param_value="false"))
        await writer.execute(update(Agent).where(Agent.id == gone.id).values(deleted_at=func.now()))

        # Archived custom labels count, but another owner's label is not a
        # reservation and must not affect the suggested label.
        original_label = "Orchard Cedar%_"
        for user, label in ((owner, original_label), (outsider, f"{original_label} (2)")):
            identity = MessengerUser(service_id=tool.id, external_id=f"user:{user.id}",
                                     display_name="Synthetic recipient", galaris_user_id=user.id, is_ai=False)
            room = Room(connection_id=original_connection.id, external_id=f"synthetic-room-{user.id}",
                        label="Unrelated stored label", kind="direct", conversation_type="text")
            writer.add_all([identity, room])
            await writer.flush()
            writer.add(RoomUser(room_id=room.id, user_id=identity.id, role="owner", archived=True, custom_label=label))
        document, hidden = [
            Document(title=f"Synthetic recipient document {name}", provider_code="native", resource_id=str(uuid4()),
                     content_hash="synthetic", owner_user_id=outsider.id, global_access=0)
            for name in ("shared", "private")
        ]
        writer.add_all([document, hidden])
        await writer.flush()
        writer.add_all([
            ShareGrant(share_id=document.share_id, agent_id=base.id, can_write=False),
            ShareGrant(share_id=document.share_id, agent_id=grove.id, can_write=False),
            ShareGrant(share_id=document.share_id, user_id=empty.id, can_write=False),
        ])
        owner_id, team_id, doc_share = owner.id, team.id, document.share_id
        global_id, global_access = global_role.id, privileges["AGENT_MANAGE_ALL"].id
        ids = base.id, cedar.id, grove.id, pine.id
        doc_id, hidden_id = str(document.id), str(hidden.id)
        people = [person.email for person in (owner, empty, blocked, plain)]

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(email):
            native.cookies.clear()
            sign_in = await native.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
            assert sign_in.status_code == 200, sign_in.text
            return {"Authorization": f"Bearer {sign_in.json()['access_token']}"}

        async def compare(headers, query, expected, *, status=200, total=None):
            python = await legacy.get(PATH, headers=headers, params=query)
            assert python.status_code == status, python.text
            if status == 200:
                body = python.json()
                assert [item["agent_id"] for item in body["agents"]] == list(expected), body
                assert body["total"] == (len(expected) if total is None else total)
            rust = await native.get(PATH, headers={**headers, "If-None-Match": '"synthetic-stale"'}, params=query)
            assert rust.status_code == status, rust.text
            if status != 422:
                assert rust.json() == python.json(), (rust.text, python.text)
            assert "no-store" in rust.headers["cache-control"]
            return rust.json()

        human, no_dialogue, blocked, plain = [await login(email) for email in people]
        # Same request as the empty Chat home, then the modal's unpaged request.
        catalogue = await compare(human, {"page": 1, "page_size": 50}, ids[:3])
        assert catalogue["agents"][0]["suggested_room_label"] == "Orchard Cedar%_ (2)"
        assert catalogue["agents"][0]["active"]
        await compare(human, {"page": 99}, ids[:3])  # no page_size means unpaged
        await compare(human, {"page": 2, "page_size": 2}, ids[2:3], total=3)
        await compare(human, {"page": 3, "page_size": 2}, [], total=3)
        await compare(human, {"search": "  cEDAR%_  ", "page_size": 500}, ids[:1])
        await compare(human, {"search": "RECIPIENTS-GROVE"}, ids[2:3])
        await compare(human, {"search": "does not exist"}, [])
        await compare({}, {}, [], status=401)
        await compare(blocked, {}, [], status=403)
        for invalid in ({"page": 0}, {"page_size": 501}, {"search": "é" * 201}, {"document_id": "not-a-uuid"}):
            await compare(human, invalid, [], status=422)

        upgraded = await login(people[0])
        chosen = await native.post("/api/authorize/switch-role", headers=upgraded, json={"role_id": global_id})
        assert chosen.status_code == 200, chosen.text
        upgraded = {"Authorization": f"Bearer {chosen.json()['access_token']}"}
        orchard = {"search": "Orchard"}
        await compare(upgraded, orchard, ids)
        await compare(human, orchard, ids[:3])
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(RolePrivilege.role_id == global_id,
                                                             RolePrivilege.privilege_id == global_access))
        await compare(upgraded, orchard, ids[:3])

        document = {"document_id": doc_id}
        await compare(human, document, (ids[0], ids[2]))
        await compare(no_dialogue, document, [])
        await compare(no_dialogue, {"document_id": hidden_id}, [], status=403)
        await compare(human, {"document_id": str(uuid4())}, [], status=404)
        await compare(plain, document, [], status=403)
        async with committed_database.begin() as writer:
            await writer.execute(delete(ShareGrant).where(ShareGrant.share_id == doc_share, ShareGrant.agent_id == ids[0]))
        await compare(human, document, [], status=403)
        async with committed_database.begin() as writer:
            writer.add(ShareGrant(share_id=doc_share, user_id=owner_id, can_write=False))
        await compare(human, document, ids[2:3])
        async with committed_database.begin() as writer:
            await writer.execute(update(TeamModel).where(TeamModel.id == team_id).values(deleted_at=func.now()))
        await compare(human, document, [])
        await compare(human, orchard, ids[:2])

        async with committed_database.begin() as writer:
            await writer.merge(Param(name="MESSENGER_ENABLED_CHANNELS", value='[]'))
        monkeypatch.setattr(runtime_settings, "MESSENGER_ENABLED_CHANNELS", "[]")
        await compare(human, orchard, [], status=503)
        async with committed_database() as observer:
            assert await observer.scalar(select(func.count()).select_from(Room)) == 2
