"""Use the real Document sidebar room-list requests against both HTTP servers."""

from datetime import datetime, timedelta, timezone
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, func, select, update

from app.agent.models import Agent
from app.chat.tests.test_native_facade import _scope
from app.connection import Connection
from app.document import Document
from app.messenger.models import MessengerUser, Room, RoomUser
from app.share import ShareGrant
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password

ROOMS = "/api/chat/rooms"
PASSWORD = "Synthetic document sidebar workshop 91"


@pytest.mark.asyncio
async def test_native_document_sidebar_filters_before_pagination_and_rechecks_live_grants(
    committed_database, monkeypatch,
):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    async with committed_database.begin() as writer:
        managed, human, other = await _scope(writer)
        human.email = "synthetic-document-sidebar-owner@example.com"
        passhash = encrypt_password(PASSWORD)
        human.hashed_password = passhash
        excluded_user = User(email="synthetic-document-sidebar-other@example.com", hashed_password=passhash,
                             is_active=True, language="en")
        requested = ("CHAT_ACCESS", "DOCUMENT_ACCESS", "CHAT_IMPERSONATE")
        grants = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(requested)))}
        reading = Role(code="synthetic-document-sidebar-reader", privileges=[grants[code] for code in requested])
        ordinary = Role(code="synthetic-document-sidebar-ordinary",
                        privileges=[grants["CHAT_ACCESS"], grants["DOCUMENT_ACCESS"]])
        writer.add_all([excluded_user, reading, ordinary])
        await writer.flush()
        writer.add_all([Assignment(user_id=human.id, role_id=reading.id, is_default=True),
                        Assignment(user_id=excluded_user.id, role_id=ordinary.id, is_default=True)])
        history, unreadable, outsider_agent = [
            Agent(user_id=owner.id, title_id=managed.title_id, first_name="Synthetic", last_name=label,
                  code=f"document-sidebar-{label.lower()}", agent_driver="internal")
            for label, owner in (("History", other), ("Private", human), ("Foreign", other))
        ]
        writer.add_all([history, unreadable, outsider_agent])
        await writer.flush()
        owned_connection = (await writer.scalars(select(Connection).where(Connection.agent_id == managed.id))).one()
        service = owned_connection.service_id
        connections = [owned_connection] + [
            Connection(service_id=service, agent_id=agent.id, active=True)
            for agent in (history, unreadable, outsider_agent)
        ]
        writer.add_all(connections[1:])
        human_identity, other_identity = [
            MessengerUser(service_id=service, external_id=f"user:{account.id}", display_name="Synthetic human",
                          galaris_user_id=account.id, is_ai=False)
            for account in (human, excluded_user)
        ]
        ai = [
            MessengerUser(service_id=service, external_id=f"agent:{agent.id}", display_name="Synthetic agent",
                          agent_id=agent.id, is_ai=True)
            for agent in (managed, history, unreadable, outsider_agent)
        ]
        writer.add_all([human_identity, other_identity, *ai])
        await writer.flush()
        now = datetime.now(timezone.utc)
        rooms = {}
        for order, (label, ix, person, archived) in enumerate((
            ("Skip newer private", 2, human_identity, False),
            ("Managed relevant", 0, human_identity, False),
            ("Skip foreign", 3, other_identity, False),
            ("History relevant", 1, human_identity, False),
            ("Archived relevant", 0, human_identity, True),
            ("Delegated relevant", 0, other_identity, False),
            ("Delegated out of management", 1, other_identity, False),
        )):
            room = Room(connection_id=connections[ix].id, external_id=f"fixture-document-sidebar-{order}",
                        label=label, kind="direct", conversation_type="text",
                        updated_at=now-timedelta(hours=order))
            writer.add(room)
            await writer.flush()
            writer.add_all([RoomUser(room_id=room.id, user_id=person.id, role="owner", archived=archived),
                            RoomUser(room_id=room.id, user_id=ai[ix].id, role="member")])
            if label == "Delegated out of management":
                # The delegated identity is a member, but the owning connection's
                # agent is not managed by the human who selected delegation.
                writer.add(RoomUser(room_id=room.id, user_id=ai[0].id, role="member"))
            rooms[label] = str(room.id)
        document, hidden = [
            Document(title=f"Synthetic conversation document {name}", provider_code="native", resource_id=str(uuid4()),
                     content_hash="synthetic", owner_user_id=user.id, global_access=0)
            for name, user in (("shared here", human), ("hidden", other))
        ]
        writer.add_all([document, hidden])
        await writer.flush()
        writer.add_all(ShareGrant(share_id=document.share_id, agent_id=agent.id, can_write=False)
                       for agent in (managed, history, outsider_agent))
        managed_id, history_id, share_id = managed.id, history.id, document.share_id
        document_uuid, document_id, other_document = document.id, str(document.id), str(hidden.id)
        role_id, doc_privilege = reading.id, grants["DOCUMENT_ACCESS"].id
        emails = human.email, excluded_user.email

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(email):
            native.cookies.clear()
            result = await native.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
            assert result.status_code == 200, result.text
            return {"Authorization": f"Bearer {result.json()['access_token']}"}

        actor, unrelated = [await login(email) for email in emails]
        request = {"include_external": False, "document_id": document_id}

        async def compare(params, labels=(), *, total=None, status=200, headers=actor):
            python = await legacy.get(ROOMS, params=params, headers=headers)
            assert python.status_code == status, python.text
            rust = await native.get(ROOMS, params=params, headers={**headers, "If-None-Match": '"fixture-stale"'})
            assert rust.status_code == status, rust.text
            if "document_id" in params:
                assert "no-store" in rust.headers["cache-control"]
            if status != 200:
                assert rust.json() == python.json(), (rust.text, python.text)
                return []
            expected = [rooms[label] for label in labels]
            for result in (python, rust):
                body = result.json()
                assert [item["id"] for item in body["items"]] == expected, body
                assert body["total"] == (len(labels) if total is None else total)
                assert body["page"] == params.get("page", 1)
                assert body["page_size"] == params.get("page_size", 50)
            return rust.json()["items"]

        first = await compare({**request, "page_size": 1}, ("Managed relevant",), total=2)
        second = await compare({**request, "page_size": 1, "page": 2}, ("History relevant",), total=2)
        assert first[0]["writable"] and not second[0]["writable"]
        await compare({**request, "page_size": 1, "page": 3}, total=2)
        await compare({**request, "search": "history"}, ("History relevant",))
        await compare({**request, "include_archived": True},
                      ("Managed relevant", "History relevant", "Archived relevant"))
        await compare({"include_external": False}, ("Skip newer private", "Managed relevant", "History relevant"))
        await compare({**request, "agent_id": managed_id},
                      ("Managed relevant", "Archived relevant", "Delegated relevant"))
        await compare({**request, "document_id": other_document}, status=403)
        await compare(request, status=403, headers=unrelated)
        await compare({**request, "document_id": str(uuid4())}, status=404)
        delegated_denied = await native.get(ROOMS, params={**request, "agent_id": history_id}, headers=actor)
        assert delegated_denied.status_code == 403

        # Revocation must change both total and page contents for the same JWT
        # without taking the history away from the personal, unscoped list.
        async with committed_database.begin() as writer:
            await writer.execute(delete(ShareGrant).where(ShareGrant.share_id == share_id,
                                                           ShareGrant.agent_id == managed_id))
        await compare({**request, "page_size": 1}, ("History relevant",))
        async with committed_database.begin() as writer:
            await writer.execute(delete(ShareGrant).where(ShareGrant.share_id == share_id,
                                                           ShareGrant.agent_id == history_id))
        await compare(request)
        await compare({"include_external": False}, ("Skip newer private", "Managed relevant", "History relevant"))
        async with committed_database.begin() as writer:
            await writer.execute(update(Document).where(Document.id == document_uuid).values(deleted_at=func.now()))
        await compare(request, status=404)
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(RolePrivilege.role_id == role_id,
                                                             RolePrivilege.privilege_id == doc_privilege))
        await compare(request, status=403)
        async with committed_database() as observer:
            assert await observer.scalar(select(func.count()).select_from(Room)) == len(rooms)
