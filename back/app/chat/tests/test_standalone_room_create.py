"""Private Chat creation, reopening, and rejection through the real native HTTP server."""

import asyncio
from uuid import UUID, uuid4

import pytest
from sqlalchemy import select, text

from app.agent.models import AgentTeam
from app.chat.tests.test_native_facade import _scope
from app.document import Document
from app.share import ShareGrant
from app.topic import Topic
from core.authorize import Assignment, Privilege, Role
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.team import TeamModel, TeamUserModel
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_standalone_create_private_chat_room_and_reopen_its_exact_receipt(committed_database) -> None:
    key = uuid4().hex[:8]
    password = "Synthetic room creation workshop 62"
    async with committed_database.begin() as writer:
        agent, owner, outsider = await _scope(writer)
        privileges = {item.code:item for item in await writer.scalars(select(Privilege).where(Privilege.code.in_(
            ["CHAT_ACCESS", "CHAT_MANAGE", "AGENT_MANAGE_ALL", "TOPIC_EDIT", "DOCUMENT_ACCESS"],
        )))}

        def role(name: str, *grants: str) -> Role:
            return Role(code=f"fixture-room-create-{name}-{key}", privileges=[privileges[grant] for grant in grants])

        ordinary = role("ordinary", "CHAT_ACCESS", "CHAT_MANAGE")
        creator = role("creator", "CHAT_ACCESS", "CHAT_MANAGE", "TOPIC_EDIT", "DOCUMENT_ACCESS")
        elevate = role("global", "CHAT_ACCESS", "CHAT_MANAGE", "AGENT_MANAGE_ALL")
        read_only = role("reader", "CHAT_ACCESS")
        encoded = encrypt_password(password)
        all_people = {name:User(email=f"room-create-{name}-{key}@example.com", hashed_password=encoded, is_active=True)
                      for name in ("teammate", "global", "reader")}
        owner.email = owner.email.replace("@example.test", "@example.com")
        outsider.email = outsider.email.replace("@example.test", "@example.com")
        owner.hashed_password = outsider.hashed_password = encoded
        team = TeamModel(name=f"Synthetic private room team {key}")
        topic = Topic(title=f"Synthetic room topic {key}")
        writer.add_all([ordinary, creator, elevate, read_only, team, topic, *all_people.values()])
        await writer.flush()
        writer.add_all([Assignment(user_id=owner.id, role_id=creator.id, is_default=True),
            Assignment(user_id=outsider.id, role_id=ordinary.id, is_default=True),
            Assignment(user_id=outsider.id, role_id=elevate.id, is_default=False),
            Assignment(user_id=all_people["teammate"].id, role_id=ordinary.id, is_default=True),
            Assignment(user_id=all_people["global"].id, role_id=elevate.id, is_default=True),
            Assignment(user_id=all_people["reader"].id, role_id=read_only.id, is_default=True),
            AgentTeam(agent_id=agent.id, team_id=team.id),
            TeamUserModel(user_id=all_people["teammate"].id, team_id=team.id)])
        document = Document(title="Synthetic room working document", provider_code="native", resource_id=str(uuid4()),
                            content_hash="synthetic", owner_user_id=owner.id, global_access=0)
        writer.add(document)
        await writer.flush()
        agent_id, owner_id, topic_id, document_id = agent.id, owner.id, str(topic.id), str(document.id)
        emails = {"owner":owner.email, "outsider":outsider.email, **{name:user.email for name,user in all_people.items()}}

    async def counts():
        async with committed_database.begin() as writer:
            return tuple((await writer.execute(text("""SELECT
                (SELECT count(*) FROM public.messenger_rooms),
                (SELECT count(*) FROM public.messenger_room_users),
                (SELECT count(*) FROM public.messenger_users)"""))).one())

    path = "/api/chat/rooms"
    payload = {"agent_id":agent_id,"label":"  Verger synthétique  ","topic_id":topic_id,"show_last_message":False}

    async def login(native, name):
        native.cookies.clear()
        result = await native.post("/api/auth/login-json", json={"email":emails[name],"password":password})
        assert result.status_code == 200, result.text
        return {"Authorization":f"Bearer {result.json()['access_token']}"}

    async with _standalone(settings.POSTGRES_DB) as native:
        tokens = {name:await login(native, name) for name in emails}
        native.cookies.clear()
        baseline = await counts()
        async with committed_database.begin() as writer:
            # Last owning participant cannot be inserted. The proposed Room
            # and any new canonical Messenger identities must roll back too.
            await writer.execute(text("ALTER TABLE public.messenger_room_users ADD CONSTRAINT fixture_room_owner_rollback "
                                      "CHECK (role <> 'owner') NOT VALID"))
        failed = await native.post(path, headers=tokens["owner"], json=payload)
        async with committed_database.begin() as writer:
            await writer.execute(text("ALTER TABLE public.messenger_room_users DROP CONSTRAINT fixture_room_owner_rollback"))
        assert failed.status_code == 500, failed.text
        assert await counts() == baseline

        denied = await native.post(path, headers=tokens["reader"], json={"agent_id":agent_id})
        assert denied.status_code == 403, denied.text
        foreign = await native.post(path, headers=tokens["outsider"], json={"agent_id":agent_id})
        assert foreign.status_code == 404, foreign.text
        no_topic_grant = await native.post(path, headers=tokens["teammate"], json=payload)
        assert no_topic_grant.status_code == 403, no_topic_grant.text
        missing_topic = await native.post(path, headers=tokens["owner"], json={**payload,"topic_id":str(uuid4())})
        assert missing_topic.status_code == 422 and missing_topic.json()["detail"] == "Topic not found."
        empty_label = await native.post(path, headers=tokens["owner"], json={**payload,"label":"   "})
        assert empty_label.status_code == 422, empty_label.text
        denied_document = await native.post(path, headers=tokens["owner"], json={**payload,"document_id":document_id})
        assert denied_document.status_code == 403 and denied_document.json()["detail"] == "The conversation agent cannot read this document."
        missing_document = await native.post(path, headers=tokens["owner"], json={**payload,"document_id":str(uuid4())})
        assert missing_document.status_code == 404 and missing_document.json()["detail"] == "Document not found."
        assert await counts() == baseline

        async with committed_database.begin() as writer:
            document = await writer.get(Document, UUID(document_id))
            assert document is not None
            writer.add(ShareGrant(share_id=document.share_id, agent_id=agent_id, can_write=False))

        answers = await asyncio.gather(*(native.post(path, headers=tokens["owner"], json={**payload,"document_id":document_id})
                                         for _ in range(2)))
        assert [answer.status_code for answer in answers] == [201, 201], [answer.text for answer in answers]
        created = [answer.json() for answer in answers]
        assert len({room["id"] for room in created}) == 2
        assert {room["label"] for room in created} == {"Verger synthétique", "Verger synthétique (2)"}
        for room in created:
            assert room["agent_id"] == agent_id and room["external_id"] == f"chat:direct:{agent_id}:{owner_id}:{room['id']}"
            assert (room["kind"], room["conversation_type"], room["role"]) == ("direct", "text", "owner")
            assert room["topic_id"] == topic_id and room["show_last_message"] is False and room["last_message"] is None
        selected = created[0]
        for name in ("teammate", "global"):
            allowed = await native.post(path, headers=tokens[name], json={"agent_id":agent_id})
            assert allowed.status_code == 201 and allowed.json()["role"] == "owner", allowed.text
            hidden = await native.get(f"{path}/{selected['id']}", headers=tokens[name])
            assert hidden.status_code == 403, hidden.text

    async with _standalone(settings.POSTGRES_DB) as rebuilt:
        owner_token = await login(rebuilt, "owner")
        listing = await rebuilt.get(path, headers=owner_token, params={"include_external":False})
        assert listing.status_code == 200, listing.text
        assert {room["id"] for room in listing.json()["items"]} == {room["id"] for room in created}
        reopened = await rebuilt.get(f"{path}/{selected['id']}", headers=owner_token)
        assert reopened.status_code == 200 and reopened.json() == selected, reopened.text

    async with committed_database.begin() as writer:
        rows = (await writer.execute(text("""SELECT m.role, identity.external_id, identity.agent_id, identity.galaris_user_id
            FROM public.messenger_room_users m JOIN public.messenger_users identity ON identity.id=m.user_id
            WHERE m.room_id=CAST(:room AS uuid) ORDER BY m.role"""), {"room":selected["id"]})).all()
        assert [tuple(row) for row in rows] == [("member",f"agent:{agent_id}",agent_id,None),
                                               ("owner",f"user:{owner_id}",None,owner_id)]
        assert await writer.scalar(text("SELECT count(*) FROM public.chat_document_conversations")) == 0
