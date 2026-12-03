"""Private Composer draft state on the same standalone API as Chat intake."""

from uuid import uuid4

import pytest
from sqlalchemy import select

from app.chat.draft_service import DraftContent
from app.chat.models import ChatDraft
from app.chat.tests.test_native_facade import _scope
from app.conversation.tests.test_standalone_round import _standalone
from app.messenger import create_internal_room
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.settings import settings
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_standalone_text_draft_keeps_session_revisions_and_never_retires_uploads(
    committed_database, unused_tcp_port_factory,
):
    family_client = uuid4()
    password = "Synthetic private text draft 61"
    async with get_db_session() as writer:
        agent, owner, stranger = await _scope(writer)
        can_send = (await writer.scalars(select(Privilege).where(Privilege.code == "CHAT_SEND"))).one()
        role = Role(code=f"fixture-chat-draft-{uuid4().hex[:8]}", privileges=[can_send])
        writer.add(role)
        owner.email = owner.email.replace("@example.test", "@example.com")
        stranger.email = stranger.email.replace("@example.test", "@example.com")
        owner.hashed_password = stranger.hashed_password = encrypt_password(password)
        await writer.flush()
        writer.add_all([
            Assignment(user_id=owner.id, role_id=role.id, is_default=True),
            Assignment(user_id=stranger.id, role_id=role.id, is_default=True),
        ])
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id, label="Synthetic private draft")
        assert room is not None
        path, owner_email, stranger_email = f"/api/chat/rooms/{room.id}/draft", owner.email, stranger.email
        room_id = room.id
        writer.add(ChatDraft(user_id=owner.id, room_id=room_id, session_key="", revision=2,
                             payload=DraftContent(client_message_id=family_client, text="Journal seed").model_dump_json()))
        await writer.commit()

    async with _standalone(unused_tcp_port_factory(), settings.POSTGRES_DB) as native:
        async def token(email):
            native.cookies.clear()
            opened = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert opened.status_code == 200, opened.text
            return {"Authorization": f"Bearer {opened.json()['access_token']}"}

        actor = await token(owner_email)
        migrated = await native.get(path, headers=actor)
        assert migrated.status_code == 200, migrated.text
        assert migrated.json()["revision"] == 2 and migrated.json()["content"]["text"] == "Journal seed"
        other_session = await token(owner_email)
        stranger = await token(stranger_email)
        assert (await native.get(path, headers=stranger)).status_code == 403
        assert (await native.get(path, headers=other_session)).json() == {"revision": 0, "content": None}
        assert (await native.get(path, headers=actor)).json() == migrated.json()

        current = {**migrated.json()["content"], "text": "Personal recovery after reload"}
        change = {"expected_revision": 2, "mutation_key": str(uuid4()), "content": current}
        saved = await native.put(path, headers=actor, json=change)
        assert saved.status_code == 200 and saved.json() == {"revision": 3, "content": current}
        assert (await native.put(path, headers=actor, json=change)).json() == saved.json()
        conflict = await native.put(path, headers=actor, json={**change, "mutation_key": str(uuid4())})
        assert conflict.status_code == 409
        has_attachment = {**current, "files": [
            {"key": str(uuid4()), "name": "synthetic.txt", "size": 1, "mime": "text/plain", "uploaded": True},
        ]}
        blocked = await native.put(path, headers=actor, json={
            "expected_revision": 3, "mutation_key": str(uuid4()), "content": has_attachment,
        })
        assert blocked.status_code == 501
        assert (await native.get(path, headers=actor)).json() == saved.json()
        async with committed_database.begin() as writer:
            row = (await writer.scalars(select(ChatDraft).where(ChatDraft.room_id == room_id))).one()
            assert row.session_key and row.revision == 3 and row.last_sent_key is None
