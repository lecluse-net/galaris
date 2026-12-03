"""Published Chat image previews never grant access to the source by themselves."""

from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.chat.tests.test_native_facade import _scope
from app.chat.tests.test_standalone_document_png import _native_process
from app.document import document_service
from app.document.document_attachment_service import add_document_attachment_bytes
from app.harness.tests.test_rust_task_attachment_delivery import _private_png
from app.messenger import create_internal_room, native_facade
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.user import HumanActor
from core.user.user_service import encrypt_password
from tests.native_storage import native_storage_mounts as native_storage_mounts


@pytest.mark.asyncio
async def test_inline_document_png_requires_the_message_and_both_live_readers(
    committed_database, native_storage_mounts, unused_tcp_port_factory,
):
    password = "Synthetic message resource visibility 31"
    png = _private_png(f"Synthetic linked preview pixels {uuid4()}")
    other_png = _private_png(f"Synthetic unlinked private pixels {uuid4()}")
    async with get_db_session() as writer:
        agent, owner, stranger = await _scope(writer)
        codes = ("CHAT_ACCESS", "DOCUMENT_ACCESS")
        role = Role(code=f"fixture-linked-preview-{uuid4().hex[:8]}", privileges=list(
            await writer.scalars(select(Privilege).where(Privilege.code.in_(codes))),
        ))
        writer.add(role)
        owner.hashed_password = stranger.hashed_password = encrypt_password(password)
        owner.email = owner.email.replace("@example.test", "@example.com")
        stranger.email = stranger.email.replace("@example.test", "@example.com")
        await writer.flush()
        writer.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True)
                        for user in (owner, stranger)])
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id, label="Synthetic resource preview room")
        other = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id, label="Synthetic wrong room")
        assert room is not None and other is not None and room.id != other.id
        identities = owner.email, stranger.email
        owner_id, agent_id, role_id = owner.id, agent.id, role.id
        room_id, other_id = room.id, other.id
        document = await document_service.create_user_document(owner_user_id=owner_id,
            editor_agent_id=None, title="Synthetic preview source", content="<p>Source</p>")
        preview = await add_document_attachment_bytes(document.id, actor_agent_id=HumanActor(owner_id),
            name="linked-preview.png", media_type="image/png", content=png)
        unlinked = await add_document_attachment_bytes(document.id, actor_agent_id=HumanActor(owner_id),
            name="unlinked-preview.png", media_type="image/png", content=other_png)
        share_id = document.share_id
        share = {"share": share_id, "agent": agent_id}
        grant_agent = text("""
            INSERT INTO public.share_grants (id,share_id,agent_id,can_write)
            VALUES (gen_random_uuid(),:share,:agent,false)
        """)
        await writer.execute(grant_agent, share)
        await writer.commit()
        reference = f"document://{document.id}/attachments/{preview.id}"
        unlinked_uri = f"document://{document.id}/attachments/{unlinked.id}"
        message = await native_facade.publish_internal_message(
            user_id=owner_id, room_id=room_id, client_message_id=uuid4(), text=f"Caption for {unlinked_uri}",
            resource_uris=[reference], language="en", release_request_transaction=True,
        )
        assert message is not None and message.status == "admitted" and message.resource_uris == [reference]
        message_id = message.id

    path = f"/api/chat/rooms/{room_id}/messages/{message_id}/previews"
    async with _native_process(unused_tcp_port_factory()) as (_, client):
        async def token(email):
            client.cookies.clear()
            opened = await client.post("/api/auth/login-json", json={"email": email, "password": password})
            assert opened.status_code == 200, opened.text
            return {"Authorization": f"Bearer {opened.json()['access_token']}"}

        actor, non_member = [await token(email) for email in identities]
        metadata = await client.get(path, headers=actor)
        assert metadata.status_code == 200, metadata.text
        assert metadata.headers["cache-control"] == "private, no-store"
        details, = metadata.json()
        assert (details["uri"], details["title"], details["media_type"], details["kind"]) == (
            reference, "linked-preview.png", "image/png", "file",
        )
        assert details["open_mode"] == "inline" and details["content"] is None
        assert details["download_available"] and not details["image_available"]
        binary = await client.get(f"{path}/content", headers=actor, params={"uri": reference})
        assert binary.status_code == 200 and binary.content == png
        assert binary.headers["content-type"] == "image/png"
        assert binary.headers["x-content-type-options"] == "nosniff"
        assert binary.headers["cache-control"] == "private, no-store"
        assert (await client.get(f"{path}/image", headers=actor, params={"uri": reference})).status_code == 404
        for uri in (unlinked_uri, f"https://example.invalid/{uuid4()}/image.png", f"file://{preview.id}"):
            assert (await client.get(f"{path}/content", headers=actor, params={"uri": uri})).status_code == 404
        other_path = f"/api/chat/rooms/{other_id}/messages/{message_id}/previews"
        assert (await client.get(other_path, headers=actor)).status_code == 404
        assert (await client.get(path, headers=non_member)).status_code == 403
        assert (await client.get(path, headers=actor, params={"agent_id": agent_id})).status_code == 403

        async def assert_unavailable():
            meta = await client.get(path, headers=actor)
            assert meta.status_code == 200 and meta.json() == []
            assert (await client.get(f"{path}/content", headers=actor, params={"uri": reference})).status_code == 404

        async with committed_database.begin() as writer:
            await writer.execute(text("DELETE FROM public.share_grants WHERE share_id=:share AND agent_id=:agent"), share)
        await assert_unavailable()
        async with committed_database.begin() as writer:
            await writer.execute(grant_agent, share)
            await writer.execute(text("""
                DELETE FROM public.role_privileges rg USING public.privileges p
                WHERE rg.role_id=:role AND p.id=rg.privilege_id AND p.code='DOCUMENT_ACCESS'
            """), {"role": role_id})
        await assert_unavailable()

        async with committed_database.begin() as writer:
            await writer.execute(text("""
                INSERT INTO public.role_privileges(role_id,privilege_id)
                SELECT :role,id FROM public.privileges WHERE code='DOCUMENT_ACCESS'
            """), {"role": role_id})
            await writer.execute(text("""
                UPDATE public.messenger_messages
                SET metadata=metadata || jsonb_build_object('conversation_output_pending',true)
                WHERE id=:id
            """), {"id": message_id})
        assert (await client.get(path, headers=actor)).status_code == 404
        assert (await client.get(f"{path}/content", headers=actor, params={"uri": reference})).status_code == 404
