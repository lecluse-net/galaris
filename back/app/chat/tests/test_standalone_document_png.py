"""Replay the private Composer reference through PostgreSQL and a real Responses stream."""

import asyncio
from base64 import b64decode, b64encode
from contextlib import asynccontextmanager
from hashlib import sha256
import os
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import select, text

from app.chat.tests.test_native_facade import _scope
from app.chat.tests.test_standalone_room_write import ANSWER, MODEL, _hold_provider
from app.conversation.models import ConversationRound, ConversationRoundMessage
from app.conversation.tests.standalone_site import configure_empty_normal_chat
from app.document import document_service
from app.document.document_attachment_service import add_document_attachment_bytes
from app.harness.tests.test_rust_task_attachment_delivery import _private_png
from app.llm import LlmProfile
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import create_internal_room
from app.messenger.models import Message
from app.topic import Topic
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.native_runtime import NATIVE_RUNTIME_BINARY
from core.settings import settings
from core.user import HumanActor
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.conftest import responses_sse as responses_sse
from tests.native_storage import native_storage_mounts as native_storage_mounts


@asynccontextmanager
async def _native_process(port):
    endpoint = f"127.0.0.1:{port}"
    process = await asyncio.create_subprocess_exec(
        str(NATIVE_RUNTIME_BINARY), "serve-native-http", "--conversation-scheduler", endpoint,
        env={**os.environ, "POSTGRES_DB": settings.POSTGRES_DB, "PATH": "/nonexistent"},
        stderr=asyncio.subprocess.PIPE,
    )
    try:
        async with httpx.AsyncClient(base_url=f"http://{endpoint}", timeout=5, trust_env=False) as client:
            async with asyncio.timeout(8):
                while True:
                    if process.returncode is not None:
                        _, stderr = await process.communicate()
                        pytest.fail(stderr.decode())
                    try:
                        if (await client.get("/api/health/ready")).status_code == 200:
                            break
                    except httpx.ConnectError:
                        pass
                    await asyncio.sleep(.05)
            yield process, client
    finally:
        if process.returncode is None:
            process.kill()
        _, stderr = await asyncio.wait_for(process.communicate(), timeout=12)
        if stderr:
            print(stderr.decode())


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", [
    "answer", "agent-before", "human-before", "receipt", "agent-receipt", "human-receipt", "source-receipt", "lost-ack",
])
async def test_standalone_document_png_preserves_authority_and_a_single_physical_receipt(
    committed_database, native_storage_mounts, unused_tcp_port_factory, responses_sse, scenario,
):
    password = "Synthetic managed Chat attachment 47"
    provider_port = unused_tcp_port_factory()
    private_marker = f"Synthetic managed PNG pixels {uuid4()}"
    png = _private_png(private_marker)
    encoded = b64encode(png).decode("ascii")
    question = "What color is the image in this fixture?"
    async with get_db_session() as writer:
        agent, owner, _ = await _scope(writer)
        codes = ("CHAT_ACCESS", "CHAT_SEND", "DOCUMENT_ACCESS")
        role = Role(code=f"fixture-png-{uuid4().hex[:8]}", privileges=list(
            await writer.scalars(select(Privilege).where(Privilege.code.in_(codes))),
        ))
        writer.add(role)
        owner.hashed_password = encrypt_password(password)
        owner.email = owner.email.replace("@example.test", "@example.com")
        await writer.flush()
        writer.add(Assignment(user_id=owner.id, role_id=role.id, is_default=True))
        await configure_empty_normal_chat(writer, agent.id)
        await writer.execute(text("UPDATE public.llm_profiles SET is_default_fallback=false WHERE is_default_fallback"))
        topic = Topic(title=f"Synthetic managed image topic {uuid4().hex[:8]}")
        writer.add(topic)
        provider = await writer.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
        if provider is None:
            provider = LLMProvider(name="Synthetic managed image provider", catalog_code="openai-api")
            writer.add(provider)
        provider.base_url = f"http://127.0.0.1:{provider_port}/v1"
        provider.api_key = get_encryption_service().encrypt("synthetic-document-png")
        provider.is_active = True
        model = LLM(provider=provider, llm_name=MODEL, code="standalone-document-png",
                    label="Synthetic managed PNG", input_image=True)
        writer.add(model)
        await writer.flush()
        profile = LlmProfile(label="Synthetic managed PNG", text_low_llm_id=model.id, decision_llm_id=None)
        writer.add(profile)
        await writer.flush()
        agent.profile_id = profile.id
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id, topic_id=topic.id,
                                          label="Synthetic PNG room")
        blocker = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id, topic_id=topic.id,
                                             label="Synthetic scheduler blocker room")
        assert room is not None and blocker is not None
        room_id, blocker_id, model_id, role_id = room.id, blocker.id, model.id, role.id
        email, user_id, agent_id = owner.email, owner.id, agent.id
        document = await document_service.create_user_document(
            owner_user_id=user_id, editor_agent_id=None, title="Synthetic editable source", content="<p>Source</p>",
        )
        other_document = await document_service.create_user_document(
            owner_user_id=user_id, editor_agent_id=None, title="Synthetic alternate source", content="<p>Other</p>",
        )
        attachment = await add_document_attachment_bytes(document.id, actor_agent_id=HumanActor(user_id),
            name="synthetic-blue.png", media_type="image/png", content=png)
        share_id = document.share_id
        await writer.execute(text("""
            INSERT INTO public.share_grants (id,share_id,agent_id,can_write)
            VALUES (gen_random_uuid(),:share,:agent,false), (gen_random_uuid(),:other,:agent,false)
        """), {"share": share_id, "other": other_document.share_id, "agent": agent_id})
        await writer.commit()

    client_id = str(uuid4())
    uri = f"document://{document.id}/attachments/{attachment.id}"
    path = f"/api/chat/rooms/{room_id}/messages"
    draft_path = f"/api/chat/rooms/{room_id}/draft"
    submitted = {
        "client_message_id": client_id, "text": question, "topic_id": None, "text_format": "composer_with_topic",
        "expected_deep": False, "language": "en", "resource_uris": [uri], "draft_revision": 1, "draft_file_keys": [],
    }

    async def login(client):
        opened = await client.post("/api/auth/login-json", json={"email": email, "password": password})
        assert opened.status_code == 200, opened.text
        return {"Authorization": f"Bearer {opened.json()['access_token']}"}

    async def revoke(writer):
        if scenario.startswith("agent-"):
            result = await writer.execute(text("""
                DELETE FROM public.share_grants WHERE share_id=:share AND agent_id=:agent
            """), {"share": share_id, "agent": agent_id})
        else:
            result = await writer.execute(text("""
               DELETE FROM public.role_privileges grant_row USING public.privileges p
               WHERE grant_row.role_id=:role AND p.id=grant_row.privilege_id AND p.code='DOCUMENT_ACCESS'
            """), {"role": role_id})
        assert result.rowcount == 1

    async def status_and_outputs(round_id):
        async with committed_database.begin() as writer:
            round_ = await writer.get(ConversationRound, round_id)
            assert round_ is not None
            outputs = list(await writer.scalars(select(Message).where(
                Message.messenger_room_id == room_id, Message.direction == "outbound",
            )))
            return round_.status, round_.delivery_state, outputs

    async def finished(round_id):
        async with asyncio.timeout(12):
            while True:
                status, delivery, outputs = await status_and_outputs(round_id)
                if status in {"SUCCEEDED", "ERROR_RESOLVED"}:
                    return status, delivery, outputs
                await asyncio.sleep(.05)

    async with _hold_provider(provider_port, responses_sse) as (requests, seen, release):
        async with _native_process(unused_tcp_port_factory()) as (process, native):
            actor = await login(native)
            content = {"client_message_id": client_id, "text": question, "files": [],
                       "resources": [{"uri": uri, "name": "synthetic-blue.png"}],
                       "effort": 2, "topic_id": None, "reply_to_message_id": None}
            saved = await native.put(draft_path, headers=actor, json={
                "expected_revision": 0, "mutation_key": str(uuid4()), "content": content,
            })
            assert saved.status_code == 200 and saved.json() == {"revision": 1, "content": content}, saved.text

            if scenario == "answer":
                # The valid file ID alone must not grant membership in a different Document.
                forged = f"document://{other_document.id}/attachments/{attachment.id}"
                denied = await native.post(path, headers=actor, json={**submitted, "resource_uris": [forged]})
                assert denied.status_code == 501, denied.text
                async with committed_database.begin() as writer:
                    stored_model = await writer.get(LLM, model_id)
                    assert stored_model is not None
                    stored_model.input_image = False
                denied = await native.post(path, headers=actor, json=submitted)
                assert denied.status_code == 501, denied.text
                async with committed_database.begin() as writer:
                    assert await writer.scalar(select(Message.id).where(Message.messenger_room_id == room_id)) is None
                    assert await writer.scalar(select(ConversationRound.id).where(ConversationRound.room_id == room_id)) is None
                    stored_model = await writer.get(LLM, model_id)
                    assert stored_model is not None
                    stored_model.input_image = True
                assert not requests
                assert (await native.get(draft_path, headers=actor)).json() == saved.json()

            if scenario.endswith("-before"):
                occupied = await native.post(f"/api/chat/rooms/{blocker_id}/messages", headers=actor, json={
                    "client_message_id": str(uuid4()), "text": "Hold this earlier test conversation.",
                    "text_format": "composer", "language": "en",
                })
                assert occupied.status_code == 201, occupied.text
                await asyncio.wait_for(seen.wait(), 8)

            response = await native.post(path, headers=actor, json=submitted)
            assert response.status_code == 201, response.text
            receipt = response.json()
            assert receipt["resource_uris"] == [uri] and receipt["files"] == []
            assert (await native.get(draft_path, headers=actor)).json() == {"revision": 2, "content": None}
            retry = await native.post(path, headers=actor, json=submitted)
            assert retry.status_code == 201 and retry.json()["id"] == receipt["id"]
            conflict = await native.post(path, headers=actor, json={**submitted, "resource_uris": []})
            assert conflict.status_code == 409, conflict.text
            async with committed_database.begin() as writer:
                round_id = await writer.scalar(select(ConversationRoundMessage.round_id).where(
                    ConversationRoundMessage.message_id == UUID(receipt["id"]), ConversationRoundMessage.role == "input",
                ))
                assert round_id is not None

            if scenario.endswith("-before"):
                async with committed_database.begin() as writer:
                    await revoke(writer)
                release.set()
                assert await finished(round_id) == ("ERROR_RESOLVED", "SKIPPED", [])
                assert len(requests) == 1  # Only the earlier unrelated conversation.
                async with committed_database.begin() as writer:
                    assert await writer.get(LLMCall, round_id) is None
                return

            await asyncio.wait_for(seen.wait(), 8)
            assert len(requests) == 1
            request = requests[0]
            assert request["model"] == MODEL and request["store"] is False
            assert request["input"][-1]["role"] == "user"
            body = request["input"][-1]["content"]
            assert body[0] == {"type": "input_text", "text": question}
            assert body[1]["type"] == "input_image"
            assert b64decode(body[1]["image_url"].removeprefix("data:image/png;base64,")) == png
            assert (await status_and_outputs(round_id))[2] == []
            if scenario == "answer":
                release.set()
                status, delivery, replies = await finished(round_id)
                assert (status, delivery) == ("SUCCEEDED", "DELIVERED")
                assert [reply.text for reply in replies] == [ANSWER]
                reopened = await native.get(path, headers=actor)
                assert reopened.status_code == 200 and {item["id"] for item in reopened.json()["items"]} == {
                    receipt["id"], str(replies[0].id),
                }
            elif scenario == "lost-ack":
                process.kill()
                await process.wait()
                release.set()
            else:
                # Freeze publication without blocking the provider's independent
                # receipt commit. Then terminate exactly between those commits.
                async with committed_database.begin() as lock:
                    await lock.execute(text("SELECT id FROM public.messenger_rooms WHERE id=:room FOR UPDATE"),
                                       {"room": room_id})
                    release.set()
                    async with asyncio.timeout(8):
                        while True:
                            async with committed_database.begin() as writer:
                                call = await writer.get(LLMCall, round_id)
                                if call is not None and call.status == "completed":
                                    break
                            await asyncio.sleep(.05)
                    process.kill()
                    await process.wait()
                    if scenario == "source-receipt":
                        changed = await lock.execute(text("""
                            UPDATE public.files SET sha256=:sha WHERE id=:file
                        """), {"sha": sha256(png + b"synthetic replacement").hexdigest(), "file": attachment.id})
                        assert changed.rowcount == 1
                    elif scenario != "receipt":
                        await revoke(lock)

        if scenario != "answer":
            async with committed_database.begin() as writer:
                await writer.execute(text("""
                    UPDATE public.conversation_rounds SET lease_expires_at = clock_timestamp() - interval '1 minute'
                    WHERE id=:id AND lease_owner='standalone-chat/v1'
                """), {"id": round_id})
            async with _native_process(unused_tcp_port_factory()):
                status, delivery, replies = await finished(round_id)
                if scenario == "receipt":
                    assert (status, delivery, [reply.text for reply in replies]) == ("SUCCEEDED", "DELIVERED", [ANSWER])
                else:
                    assert (status, delivery, replies) == ("ERROR_RESOLVED", "SKIPPED", [])

    async with committed_database.begin() as writer:
        assert len(requests) == 1
        call = await writer.get(LLMCall, round_id)
        assert call is not None
        assert call.request_messages[-1] == {
            "role": "user", "content": question, "resource_image": {"uri": uri, "sha256": sha256(png).hexdigest()},
        }
        captures = await writer.scalar(text("""
            SELECT to_jsonb(c)::text || coalesce((SELECT string_agg(to_jsonb(e)::text,'')
                FROM public.llm_call_events e WHERE e.call_id=c.id),'')
            FROM public.llm_calls c WHERE c.id=:id
        """), {"id": round_id})
        assert captures is not None
        assert encoded not in captures and private_marker not in captures and "data:image/png" not in captures
