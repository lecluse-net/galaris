"""A real standalone Chat records contact observations independently of its reply."""

import asyncio
from datetime import datetime, timedelta, timezone
import json
from uuid import UUID, uuid4

import pytest
from aiohttp import web
from sqlalchemy import select, text

from app.agent.contact_discovery import ContactDiscoverySource
from app.chat.tests.test_native_facade import _scope
from app.contact.discovery import enqueue_contact_discovery, process_contact_discovery
from app.contact.models import ContactDiscoveryJob
from app.conversation.models import ConversationRound, ConversationRoundMessage
from app.conversation.tests.standalone_site import configure_empty_normal_chat
from app.conversation.tests.test_standalone_round import _standalone
from app.llm import LLM, LLMProvider, LlmProfile
from app.memory import contact_labels, create_address_book_contact, update_messenger_contact
from app.memory.models import MemoryItem
from app.memory.tests.conftest import memory_storage as memory_storage
from app.messenger import create_internal_room
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.params import runtime_settings
from core.user.user_service import encrypt_password
from core.util import detect_contact_infos, get_encryption_service


_PLAIN = "Bonjour, décris le ciel au lever du jour."
_EMAIL = "Élie Fiction utilise Contact.Elie+chat@EXAMPLE.ORG. Contact.Elie+chat@EXAMPLE.ORG est la même adresse."
_AFTER = "Propose une autre formule de salutation."
_ANSWER = "Une réponse synthétique qui ne contient aucune coordonnée."
_CONTACT_LABEL = "Équipe Boîte Nord"
_MODEL = "deepseek-v4-pro"


@pytest.mark.asyncio
async def test_native_chat_capture_keeps_no_observation_and_durable_email_distinct(
    committed_database, memory_storage, monkeypatch, unused_tcp_port_factory,
):
    # Scope this witness to Contact. Memory/context, tools and skills are
    # independent effects and are intentionally not covered by this model.
    provider_port = unused_tcp_port_factory()
    password = "Synthetic password for authorized Chat capture"
    async with get_db_session() as db:
        agent, owner, outsider = await _scope(db)
        await configure_empty_normal_chat(db, agent.id)
        await db.execute(text("UPDATE public.params SET value='true' WHERE name='CONTACT_CAPTURE_ENABLED'"))
        await db.execute(text("UPDATE public.llm_profiles SET is_default_fallback=false WHERE is_default_fallback"))
        codes = ("CHAT_ACCESS", "CHAT_SEND")
        grants = list(await db.scalars(select(Privilege).where(Privilege.code.in_(codes))))
        assert {privilege.code for privilege in grants} == set(codes)
        role = Role(code=f"synthetic-native-contact-{uuid4().hex[:8]}", privileges=grants)
        db.add(role)
        for user in (owner, outsider):
            user.email = user.email.replace("@example.test", "@example.com")
            user.hashed_password = encrypt_password(password)
        await db.flush()
        db.add_all(Assignment(user_id=user.id, role_id=role.id, is_default=True) for user in (owner, outsider))
        provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "deepseek"))
        if provider is None:
            provider = LLMProvider(name="Synthetic Contact upstream", catalog_code="deepseek")
            db.add(provider)
        provider.base_url = f"http://127.0.0.1:{provider_port}/v1"
        provider.api_key = get_encryption_service().encrypt("synthetic-contact-upstream-key")
        provider.is_active = True
        await db.flush()
        model = await db.scalar(select(LLM).where(LLM.llm_provider_id == provider.id, LLM.llm_name == _MODEL))
        if model is None:
            model = LLM(provider=provider, llm_name=_MODEL, code=f"synthetic-contact-model-{uuid4().hex}",
                        label="Synthetic Contact upstream", cost_per_input_token=1, cost_per_output_token=2)
            db.add(model)
            await db.flush()
        profile = LlmProfile(label="Synthetic Contact normal Chat", text_low_llm_id=model.id, text_low_reasoning_effort="none")
        db.add(profile)
        await db.flush()
        agent.agent_driver = "internal"
        agent.profile_id = profile.id
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id)
        assert room is not None
        room_id, agent_id, owner_email, outsider_email = room.id, agent.id, owner.email, outsider.email
        database = await db.scalar(text("SELECT current_database()"))
        assert database is not None

    monkeypatch.setenv("PATH", "/nonexistent")
    monkeypatch.setattr(runtime_settings, "CONTACT_CAPTURE_ENABLED", True)
    provider_calls = []

    async def jobs():
        async with committed_database() as db:
            return list(await db.scalars(select(ContactDiscoveryJob).where(ContactDiscoveryJob.agent_id == agent_id)))

    async def contact_revisions():
        async with committed_database() as db:
            return dict((await db.execute(select(MemoryItem.id, MemoryItem.revision).where(
                MemoryItem.owner_agent_id == agent_id, MemoryItem.source_managed.is_(True),
                MemoryItem.managed_source_kind == "messenger_contact", MemoryItem.deleted_at.is_(None),
            ))).tuples().all())

    async def upstream(request):
        payload = await request.json()
        assert request.path == "/v1/chat/completions" and payload["model"] == _MODEL
        assert request.headers["Authorization"] == "Bearer synthetic-contact-upstream-key"
        assert not payload.get("tools")
        provider_calls.append((payload["messages"][-1]["content"], len(await jobs())))
        base = {"id": f"chatcmpl-synthetic-contact-{len(provider_calls)}", "object": "chat.completion.chunk", "model": _MODEL}
        frames = [
            {**base, "choices": [{"index": 0, "delta": {"role": "assistant", "content": _ANSWER}, "finish_reason": None}]},
            {**base, "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]},
            {**base, "choices": [], "usage": {"prompt_tokens": 9, "completion_tokens": 6, "total_tokens": 15,
                                               "prompt_cache_hit_tokens": 3, "prompt_cache_miss_tokens": 6}},
        ]
        return web.Response(content_type="text/event-stream", text="".join(f"data: {json.dumps(frame)}\n\n" for frame in frames)
                            + "data: [DONE]\n\n")

    async def wait_round(input_id):
        async with asyncio.timeout(12):
            while True:
                async with committed_database() as db:
                    round_ = await db.scalar(select(ConversationRound).join(ConversationRoundMessage).where(
                        ConversationRoundMessage.message_id == UUID(input_id), ConversationRoundMessage.role == "input",
                    ))
                    if round_ is not None:
                        assert round_.status != "ERROR_RESOLVED", round_.last_error
                        if round_.status == "SUCCEEDED":
                            return str(round_.id)
                await asyncio.sleep(.05)

    async def login(native, email):
        native.cookies.clear()
        signed = await native.post("/api/auth/login-json", json={"email": email, "password": password})
        assert signed.status_code == 200, signed.text
        return {"Authorization": f"Bearer {signed.json()['access_token']}"}

    server = web.Application()
    server.router.add_post("/v1/chat/completions", upstream)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    path = f"/api/chat/rooms/{room_id}/messages"
    try:
        await web.TCPSite(runner, "127.0.0.1", provider_port).start()
        async with _standalone(unused_tcp_port_factory(), database) as native:
            actor, outsider_headers = await login(native, owner_email), await login(native, outsider_email)
            plain = {"client_message_id": str(uuid4()), "text": _PLAIN}
            assert (await native.post(path, headers=outsider_headers, json=plain)).status_code == 403
            accepted = await native.post(path, headers=actor, json=plain)
            assert accepted.status_code == 201, accepted.text
            await wait_round(accepted.json()["id"])
            assert await jobs() == []
            # Messenger independently projects the already linked human
            # speaker. Contact acquisition must not add another person.
            existing_interlocutors = set(await contact_revisions())
            [interlocutor_id] = existing_interlocutors
            async with get_db_session():
                await update_messenger_contact(contact_item_id=interlocutor_id,
                    display_name=_CONTACT_LABEL, defer_commit=True)
                assert await contact_labels(owner_agent_id=agent_id, contact_item_ids={interlocutor_id}) == {
                    interlocutor_id: _CONTACT_LABEL,
                }

            for value in ("Le numéro est +33 1 23 45 67 89.", "Telegram: synthetic_contact",
                          "Merci pour le détail @non_resolu"):
                rejected = await native.post(path, headers=actor, json={"client_message_id": str(uuid4()), "text": value})
                assert rejected.status_code == 501, rejected.text
            assert len(provider_calls) == 1 and await jobs() == []

            email = {"client_message_id": str(uuid4()), "text": _EMAIL}
            accepted = await native.post(path, headers=actor, json=email)
            assert accepted.status_code == 201, accepted.text
            round_id = await wait_round(accepted.json()["id"])
            [saved] = await jobs()
            detected = detect_contact_infos(_EMAIL)
            assert len(detected) == 2, "Fixture repeats the same literal coordinate"
            assert (saved.source_kind, saved.source_ref, saved.status, saved.attempts) == (
                "conversation_round", round_id, "pending", 0,
            )
            assert saved.coordinate == detected[0].model_dump(mode="json")
            assert saved.context["current"] == _EMAIL and saved.contact_item_id is None
            assert [item["kind"] for item in saved.context["history"]] == ["human", "AI", "human"]
            assert [item["text"] for item in saved.context["history"]] == [_PLAIN, _ANSWER, _EMAIL]
            assert [item["speaker"] for item in saved.context["history"] if item["kind"] == "human"] == [
                _CONTACT_LABEL, _CONTACT_LABEL,
            ]

            # Reuse the real legacy queue entrance to verify compatibility
            # of its observation key, not merely deduplication within Rust.
            async with get_db_session():
                await enqueue_contact_discovery(ContactDiscoverySource(agent_id, "conversation_round", round_id,
                    _EMAIL, tuple(saved.context["history"]), tuple(detected)))
            assert [row.id for row in await jobs()] == [saved.id]

        async with _standalone(unused_tcp_port_factory(), database) as native:
            actor = await login(native, owner_email)
            replay = await native.post(path, headers=actor, json=email)
            assert replay.status_code == 201 and replay.json()["id"] == accepted.json()["id"]
            assert [row.id for row in await jobs()] == [saved.id]

            next_ = await native.post(path, headers=actor, json={"client_message_id": str(uuid4()), "text": _AFTER})
            assert next_.status_code == 201, next_.text
            await wait_round(next_.json()["id"])
            assert [row.id for row in await jobs()] == [saved.id]
            assert provider_calls == [(_PLAIN, 0), (_EMAIL, 1), (_AFTER, 1)]
            assert set(await contact_revisions()) == existing_interlocutors

        # A known address lets the real historical worker recover the same job
        # without an inference boundary. Seed the address only after observing
        # that the standalone admission itself did not create a contact card.
        async with get_db_session() as db:
            known = await create_address_book_contact(owner_agent_id=agent_id, display_name="Élie Fiction",
                email=detected[0].normalized_value, defer_commit=True)
            interrupted = await db.get(ContactDiscoveryJob, saved.id)
            assert interrupted is not None and interrupted.status == "pending"
            interrupted.status, interrupted.attempts = "running", 1
            interrupted.lease_token = uuid4()
            interrupted.lease_expires_at = datetime.now(timezone.utc) - timedelta(minutes=1)
        before_recovery = await contact_revisions()
        assert before_recovery.keys() == existing_interlocutors | {known.memory_item_id}

        async def worker():
            async with get_db_session():
                return await process_contact_discovery()

        assert sorted(await asyncio.gather(worker(), worker())) == [0, 1]
        assert await worker() == 0
        [finished] = await jobs()
        assert (finished.id, finished.status, finished.attempts, finished.contact_item_id, finished.cost) == (
            saved.id, "success", 2, known.memory_item_id, 0,
        )
        assert await contact_revisions() == before_recovery
        assert provider_calls == [(_PLAIN, 0), (_EMAIL, 1), (_AFTER, 1)]
    finally:
        await runner.cleanup()
