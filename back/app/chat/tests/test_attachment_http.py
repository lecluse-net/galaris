"""Multipart binding, resource ACLs and persistence through the actual Chat API."""

import json
from unittest.mock import AsyncMock, Mock
from uuid import UUID, uuid4

import pytest
import pytest_asyncio
from httpx import ASGITransport, AsyncClient
from sqlalchemy import select

from app.chat import storage
from app.conversation import facade as conversation_facade
from app.file_share import ResourceContext, resource_create
from app.messenger import create_internal_room, journal
from app.messenger.models import Message
from core.authorize.models import Assignment, Privilege, Role
from core.database import get_db_session
from core.user.auth_service import create_access_token
from tests.conftest import responses_sse  # noqa: F401

from .test_native_facade import _scope


@pytest_asyncio.fixture
async def attachment_context(committed_database, monkeypatch, tmp_path):
    from core.database import middleware
    from main import app

    # Journal admission uses independent commits. A shared rollback connection
    # cannot represent those transactions or prove persistence across requests.
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(storage, "root", lambda: tmp_path / "chat")
    monkeypatch.setattr(conversation_facade, "wake", Mock())
    async with get_db_session() as db:
        agent, owner, _ = await _scope(db)
        other_agent, _, _ = await _scope(db)
        role = Role(code=f"synthetic-chat-{uuid4().hex}", privileges=list(await db.scalars(select(Privilege))))
        db.add(role)
        await db.flush()
        db.add(Assignment(user_id=owner.id, role_id=role.id))
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id)
        source = await resource_create(ResourceContext(agent.id, "internal"), "file://",
            b"Synthetic internal attachment", name="internal.txt")
        denied = await resource_create(ResourceContext(other_agent.id, "internal"), "file://",
            b"Synthetic private attachment", name="private.txt")
        token = create_access_token({"sub": owner.email, "user_id": owner.id, "role_id": role.id})
        context = {
            "user_id": owner.id, "user_email": owner.email, "role_id": role.id,
            "url": f"/api/chat/rooms/{room.id}/attachments",
            "agent_id": agent.id, "other_agent_id": other_agent.id,
            "room_id": room.id, "connection_id": room.connection_id, "room_external_id": room.external_id,
            "headers": {"Authorization": f"Bearer {token}"}, "uri": source.uri,
            "denied_uri": denied.uri, "root": tmp_path / "chat",
        }
    async with AsyncClient(transport=ASGITransport(app=app), base_url="http://localhost") as client:
        yield {**context, "client": client}


@pytest.mark.asyncio
async def test_chat_admission_and_reply_share_one_sql_connection(attachment_context, committed_database, monkeypatch):
    from sqlalchemy.ext.asyncio import async_sessionmaker, create_async_engine
    from core.database import database, middleware
    from app.conversation import ConversationOutcome
    from app.conversation.service import claim_next_round, complete_round

    ctx = attachment_context
    engine = create_async_engine(committed_database.kw["bind"].url, pool_size=1, max_overflow=0, pool_timeout=2)
    factory = async_sessionmaker(engine, expire_on_commit=False)
    monkeypatch.setattr(database, "AsyncSessionLocal", factory)
    monkeypatch.setattr(middleware, "AsyncSessionLocal", factory)
    path = f"/api/chat/rooms/{ctx['room_id']}/messages"
    body = {"client_message_id": str(uuid4()), "text": "Synthetic single-connection admission"}
    try:
        first = await ctx["client"].post(path, headers=ctx["headers"], json=body)
        assert first.status_code == 201, first.text
        retry = await ctx["client"].post(path, headers=ctx["headers"], json=body)
        assert retry.status_code == 201 and retry.json()["id"] == first.json()["id"]
        assert retry.json()["status"] == "admitted"
        async with get_db_session():
            turn = await claim_next_round("single-connection-worker")
            assert turn is not None and turn.room_id == ctx["room_id"]
            status = await complete_round(turn.id, ConversationOutcome(text="Synthetic reply"), lease_token=turn.lease_token)
            assert status == "SUCCEEDED", turn.last_error
        async with get_db_session() as db:
            replies = (await db.scalars(select(Message).where(
                Message.messenger_room_id == ctx["room_id"], Message.direction == "outbound",
            ))).all()
            assert [reply.text for reply in replies] == ["Synthetic reply"]
    finally:
        await engine.dispose()


@pytest.mark.asyncio
@pytest.mark.parametrize(("prefix", "controls", "action_key"), [
    pytest.param("@work ", {}, "direct-submit:df1e833bd6e3d4482a976614b3f99f0e", id="literal-tag"),
    pytest.param("", {}, "direct-submit:df1e833bd6e3d4482a976614b3f99f0e", id="hidden-control"),
    pytest.param(
        "@work @exec @standard ", {"forced_route": "EXEC", "forced_effort": "standard"},
        "direct-submit:d5a26f14b94198f79a4655b7fe0f7e8a", id="explicit-exec",
    ),
])
async def test_chat_work_directive_admits_one_work_with_a_real_preparation(
    attachment_context, inference_db, monkeypatch: pytest.MonkeyPatch, responses_sse,
    prefix: str, controls: dict[str, str], action_key: str,
) -> None:
    import httpx
    import httpx2

    from app.agent import AIResult, Agent
    from app.agent.models import AgentTeam
    from app.conversation import controller, scheduler
    from app.conversation.models import ConversationRoundMessage, ConversationWorkLink
    from app.conversation.service import claim_next_round
    from app.harness.conversation import HarnessConversationController
    from app.llm import LLMCall, LlmProfile
    from app.llm.provider_models import LLM, LLMProvider
    from app.messenger import WORK_REQUESTED_METADATA_KEY
    from app.work import runner
    from app.work.models import Work, WorkStatus
    from core.team.models import Team, TeamUser
    from core.user import UserModel
    from core.util import visible_text

    ctx = attachment_context
    db = inference_db
    agent = await db.get(Agent, ctx["agent_id"])
    assert agent is not None
    member = UserModel(
        email="synthetic-work-sender@example.test", display_name="Synthetic sender",
        hashed_password="unused", is_active=True,
    )
    team = Team(name="Synthetic work team")
    send = (await db.scalars(select(Privilege).where(Privilege.code == "CHAT_SEND"))).one()
    provider = (await db.scalars(select(LLMProvider).where(LLMProvider.catalog_code == "openrouter"))).one()
    allowed = Role(code="synthetic-work-sender", privileges=[send])
    forbidden = Role(code="synthetic-work-reader", privileges=[])
    provider.api_key = "test-key"
    model = LLM(code="synthetic-work-objective", label="Synthetic preparation",
                llm_name="deepseek/deepseek-v4-flash-0731", provider=provider)
    conversation_model = LLM(code="synthetic-unused-reply", label="Synthetic reply",
                             llm_name="synthetic-must-not-be-called", provider=provider)
    db.add_all([member, team, allowed, forbidden, model, conversation_model])
    await db.flush()
    db.add_all([
        AgentTeam(agent_id=agent.id, team_id=team.id), TeamUser(team_id=team.id, user_id=member.id),
        Assignment(user_id=member.id, role_id=allowed.id), Assignment(user_id=member.id, role_id=forbidden.id),
    ])
    profile = LlmProfile(label="Synthetic work preparation", text_standard_llm_id=model.id,
                         text_low_llm_id=conversation_model.id)
    db.add(profile)
    await db.flush()
    agent.profile_id = profile.id
    room = await create_internal_room(actor_user_id=member.id, agent_id=agent.id)
    assert room is not None and agent.user_id != member.id

    def headers(role: Role) -> dict[str, str]:
        token = create_access_token({"sub": member.email, "user_id": member.id, "role_id": role.id})
        return {"Authorization": f"Bearer {token}"}

    source = "Prépare un mémo de planètes fictives.\nConserve la valeur < 7 & la colonne « phase »."
    submitted = prefix + source
    label = "Catalogue fictif"
    context = "<p>Utiliser uniquement les valeurs du catalogue synthétique.</p>"
    calls = []

    async def upstream(_transport, request):
        body = json.loads(request.content)
        assert request.url.host == "openrouter.ai" and body["model"] == model.llm_name
        assert body["tool_choice"] == "required"
        assert submitted in json.dumps(body, ensure_ascii=False).replace("\\n", "\n")
        calls.append(body)
        tool = next(tool for tool in body["tools"] if tool["type"] == "function")
        response = {
            "id": "resp_work_directive", "object": "response", "model": model.llm_name,
            "created_at": 1, "status": "completed", "output": [{
                "id": "fc_work_directive", "type": "function_call", "call_id": "call_work_directive",
                "name": tool["name"], "status": "completed",
                "arguments": json.dumps({"label": label, "objective": context, "write_targets": []}),
            }],
        }
        return httpx.Response(200, headers={"content-type": "text/event-stream"}, content=responses_sse(response))

    async def unexpected_network(*args, **kwargs):
        pytest.fail("Only the synthetic preparation provider may receive a request")

    monkeypatch.setattr(httpx.AsyncHTTPTransport, "handle_async_request", upstream)
    monkeypatch.setattr(httpx2.AsyncHTTPTransport, "handle_async_request", unexpected_network)
    monkeypatch.setattr(controller, "_controller", HarnessConversationController())
    wakeups = []
    monkeypatch.setattr(runner, "go_next", wakeups.append)

    path = f"/api/chat/rooms/{room.id}/messages"
    payload = {"client_message_id": str(uuid4()), "text": submitted, "language": "fr",
               "work_requested": not prefix, "expected_deep": False}
    denied = await ctx["client"].post(path, headers=headers(forbidden), json=payload)
    assert denied.status_code == 403
    assert await db.scalar(select(Message.id).where(
        Message.remote_message_id == payload["client_message_id"]
    )) is None
    posted = await ctx["client"].post(path, headers=headers(allowed), json=payload)
    assert posted.status_code == 201, posted.text
    payload_out = posted.json()
    inbound_id = UUID(payload_out["id"])
    visible_source = prefix.removeprefix("@work ") + source
    assert (payload_out["direction"], payload_out["text"], payload_out["status"]) == (
        "inbound", visible_source, "admitted",
    )
    inbound = await db.get(Message, inbound_id)
    assert inbound is not None and inbound.requester_user_id == member.id
    assert inbound.text == submitted
    assert inbound.metadata_.get(WORK_REQUESTED_METADATA_KEY) is (None if prefix else True)

    round_ = await claim_next_round("synthetic-work-directive-worker")
    assert round_ is not None and round_.room_id == room.id and round_.lease_token is not None
    await scheduler._execute_action(round_.id, round_.lease_token)
    repeated = await ctx["client"].post(path, headers=headers(allowed), json=payload)
    assert repeated.status_code == 201 and repeated.json()["id"] == str(inbound_id)
    assert await claim_next_round("synthetic-work-directive-replay") is None

    await db.refresh(round_)
    assert (round_.status, round_.delivery_state, round_.effect_started) == ("SUCCEEDED", "DELIVERED", True)
    assert round_.requester_user_id == member.id
    work_link = (await db.scalars(select(ConversationWorkLink).where(
        ConversationWorkLink.round_id == round_.id
    ))).one()
    work = await db.get(Work, work_link.work_id)
    assert work is not None and work.status == WorkStatus.CREATE and work.label == label
    assert work.requester_user_id == member.id and work.agent_id == agent.id
    assert (work.message_platform, work.message_group_id, work.messenger_connection_id) == (
        "internal", str(room.id), room.connection_id,
    )
    assert work.messages is None and work.effort == "standard"
    assert (work.forced_route, work.forced_effort) == (
        controls.get("forced_route"), controls.get("forced_effort"),
    )
    assert work.data["objective_is_standalone"] is True
    assert work_link.action_key == action_key
    assert work.data["conversation_action_key"] == work_link.action_key
    assert submitted in visible_text(work.data["_original_demand"])
    assert submitted in visible_text(work.objective) and visible_text(context) in visible_text(work.objective)
    assert "&lt; 7 &amp;" in work.objective
    assert wakeups == [work.id]
    assert len(calls) == 1
    preparation = (await db.scalars(select(LLMCall).where(
        LLMCall.conversation_round_id == round_.id
    ))).one()
    assert (preparation.purpose, preparation.status, preparation.llm_id) == (
        "conversation.work_objective", "completed", model.id,
    )
    assert preparation.work_id is None and preparation.agent_run_id == round_.id

    output = (await db.scalars(select(Message).join(
        ConversationRoundMessage, ConversationRoundMessage.message_id == Message.id,
    ).where(ConversationRoundMessage.round_id == round_.id, ConversationRoundMessage.role == "output"))).one()
    acknowledgement = (
        "J’ai créé et lancé le travail « Catalogue fictif ». "
        "Je publierai son résultat ici dès qu’il sera terminé."
    )
    assert output.direction == "outbound" and output.text == acknowledgement
    result = AIResult.model_validate(round_.execution_result)
    assert result.success and result.result == acknowledgement and result.cost == 0.0
    assert result.metadata["deterministic_control"] is True and result.tools_used == ["work_run"]
    tool, text = result.messages
    assert tool.tool_arguments == {"objective": source, "auto_approve": False, **controls}
    assert tool.content == f"Work admission completed: created=True, work=galaris://work/{work.id}"
    assert text.type == "text" and text.content == acknowledgement


@pytest.mark.asyncio
@pytest.mark.parametrize("stop_mode", ["cancel", "force", "force-after-cancel", "wrong-worker", "python-owned"])
async def test_native_queued_chat_work_stays_visible_and_can_be_cancelled(attachment_context, monkeypatch, stop_mode):
    from datetime import datetime, timezone

    from app.agent import AIMessage, AIResult
    from app.conversation.contracts import ConversationOutcome
    from app.conversation.models import ConversationRoundAttempt, ConversationRoundMessage, ConversationWorkLink
    from app.conversation.service import claim_next_round, complete_round
    from app.llm.models import LLMInference, LLMInferenceAttempt
    from app.work import runner, scheduler, work_service
    from app.work.models import NATIVE_TEXT_LEASE_OWNER, Work, WorkAttempt, WorkStatus

    monkeypatch.setattr(work_service, "_queued_chat_force_stop", None, raising=False)
    conversation_facade.register_runtime()
    kick = Mock()
    monkeypatch.setattr(runner, "go_next", kick)
    ctx = attachment_context
    http = ctx["client"]
    source = "Summarize the synthetic note."
    native_owner = stop_mode != "python-owned"
    retains_owner = stop_mode not in ("wrong-worker", "python-owned")
    worker = "synthetic-chat-acceptance" if stop_mode == "wrong-worker" else "rust-native-chat-work-objective"
    posted = await http.post(f'/api/chat/rooms/{ctx["room_id"]}/messages', headers=ctx["headers"], json={
        "client_message_id": str(uuid4()), "text": source, "work_requested": True, "language": "en",
    })
    assert posted.status_code == 201, posted.text
    input_id = UUID(posted.json()["id"])
    async with get_db_session() as db:
        round_ = await claim_next_round(worker)
        assert round_ is not None and round_.room_id == ctx["room_id"] and round_.lease_token is not None
        read = (await db.scalars(select(Privilege).where(Privilege.code == "WORK_ACCESS"))).one()
        reader = Role(code="synthetic-native-chat-reader", privileges=[read])
        db.add(reader)
        await db.flush()
        db.add(Assignment(user_id=ctx["user_id"], role_id=reader.id))
        token = create_access_token({"sub": ctx["user_email"], "user_id": ctx["user_id"], "role_id": reader.id})
        read_headers = {"Authorization": f"Bearer {token}"}
        action_key = "direct-submit:0123456789abcdef0123456789abcdef"
        work = Work(
            id=uuid4(), label="Synthetic queued Chat work", objective=f"<p>{source}</p>",
            status=WorkStatus.CREATE, agent_id=ctx["agent_id"], requester_user_id=ctx["user_id"],
            lease_owner=NATIVE_TEXT_LEASE_OWNER if native_owner else None, messenger_connection_id=ctx["connection_id"],
            messenger_message_id=input_id, message_platform="internal", message_group_id=str(round_.room_id),
            data={"origin": "conversation", "conversation_round_id": str(round_.id),
                  "conversation_action_key": action_key, "message_id": str(input_id), "objective_is_standalone": True},
        )
        work_id = work.id
        db.add(work)
        await db.flush()
        link = ConversationWorkLink(round_id=round_.id, work_id=work_id, action_key=action_key,
                                    notification_work_attempt_count=0)
        db.add(link)
        await db.commit()
        text = "I accepted the queued Work."
        outcome = ConversationOutcome(text=text, effect_started=True, execution_result=AIResult(
            prompt=source, result=text, messages=[AIMessage(type="text", content=text)],
            metadata={"deterministic_control": True},
        ))
        assert await complete_round(round_.id, outcome, lease_token=round_.lease_token) == "SUCCEEDED"
        link_id = link.id

        # The HTTP ingress and original delivery run as usual. The isolated database
        # supplies the proof written by the Rust objective preparation and reply.
        prep = (await db.scalars(select(ConversationRoundAttempt).where(
            ConversationRoundAttempt.round_id == round_.id,
        ))).one()
        assert prep.status == "SUCCESS" and prep.finished_at is not None
        inbound = await db.get(Message, input_id)
        assert inbound is not None and inbound.status == "admitted" and inbound.messenger_user_id is not None
        inbound.created_by = ctx["user_id"]
        inbound.sender_messenger_user_id = inbound.messenger_user_id
        ack = (await db.scalars(select(Message).join(
            ConversationRoundMessage, ConversationRoundMessage.message_id == Message.id,
        ).where(ConversationRoundMessage.round_id == round_.id, ConversationRoundMessage.role == "output"))).one()
        ack.remote_message_id = f"standalone-round:{round_.id}"
        ack.status = "accepted"
        ack.messenger_user_id = inbound.sender_messenger_user_id
        ack.metadata_ = {**ack.metadata_, "conversation_round_id": str(round_.id)}
        db.add(LLMInference(
            id=prep.id, status="completed", requester_user_id=ctx["user_id"],
            request={"purpose": "conversation.work_objective", "run_id": str(round_.id), "agent_id": ctx["agent_id"]},
            authority={
                "source_kind": "conversation", "source_id": f"round:{round_.id}:attempt:{prep.id}",
                "conversation_input_id": str(input_id),
                "origin_claim": {
                    "kind": "work_objective", "input_id": str(input_id), "role_id": ctx["role_id"],
                    "round": {"round_id": str(round_.id), "attempt_id": str(prep.id),
                              "lease_token": str(prep.lease_token), "agent_id": ctx["agent_id"]},
                },
            },
        ))
        await db.flush()
        db.add(LLMInferenceAttempt(inference_id=prep.id, number=1, status="completed",
                                   completed_at=datetime.now(timezone.utc), result={"success": True}))
        await db.commit()

    if native_owner:
        assert await scheduler._next_work(set(), set()) is None
        assert await scheduler._claim_specific(work_id, priority=-1) is None
    path = f"/api/work/{work_id}"
    visible = await http.get(path, headers=read_headers)
    assert visible.status_code == 200 and visible.json()["status"] == "CREATE"
    revision = visible.json()["revision"]
    activity = await http.post("/api/work/activity", headers=read_headers, json={"work_ids": [str(work_id)]})
    assert activity.status_code == 200, activity.text
    [snapshot] = activity.json()
    assert snapshot["phase"] == "CREATE" and snapshot["operational"]["operational_state"] == "QUEUED"
    assert snapshot["attempt_number"] == 0 and snapshot["latest_attempt"] is None and snapshot["run_id"] is None
    if native_owner:
        assert (await http.post(f"{path}/run", headers=ctx["headers"])).status_code == 409

    expected_last_error = None
    cancelled_feedback = None
    if stop_mode in ("cancel", "force-after-cancel"):
        cancel = f"{path}/cancel"
        assert (await http.post(cancel, headers=read_headers, json={"expected_revision": revision})).status_code == 403
        stale = await http.post(cancel, headers=ctx["headers"], json={"expected_revision": revision + 1})
        assert stale.status_code == 409
        cancelled = await http.post(cancel, headers=ctx["headers"], json={"expected_revision": revision})
        assert cancelled.status_code == 200 and cancelled.json()["status"] == "ERROR"
        cancelled_feedback = cancelled.json()["feedback"]
        async with get_db_session() as db:
            link = await db.get(ConversationWorkLink, link_id)
            assert link is not None and link.notification_state == "IDLE"
            expected_last_error = await db.scalar(select(Work.last_error).where(Work.id == work_id))

    if stop_mode != "cancel":
        force = f"{path}/force-terminate"
        assert (await http.post(force, headers=read_headers, json={"expected_revision": revision})).status_code == 403
        stopped = await http.post(force, headers=ctx["headers"], json={"expected_revision": revision + 1})
        assert stopped.status_code == 200 and stopped.json()["status"] == "ERROR", stopped.text
        if stop_mode == "force-after-cancel":
            assert stopped.json()["feedback"] == cancelled_feedback
        else:
            async with get_db_session() as db:
                expected_last_error = await db.scalar(select(Work.last_error).where(Work.id == work_id))
        repeated = await http.post(force, headers=ctx["headers"], json={"expected_revision": revision})
        assert repeated.status_code == 200 and repeated.json()["feedback"] == stopped.json()["feedback"]

    async with get_db_session() as db:
        work = await db.get(Work, work_id)
        assert work is not None and work.status == WorkStatus.ERROR and work.attempt_count == 0
        assert work.lease_owner == (NATIVE_TEXT_LEASE_OWNER if retains_owner else None)
        assert expected_last_error is not None and work.last_error == expected_last_error
        assert not work.cancel_requested
        assert work.lease_token is None and work.lease_expires_at is None
        assert await db.scalar(select(WorkAttempt.id).where(WorkAttempt.work_id == work_id)) is None
        stopped_revision = work.revision
        link = await db.get(ConversationWorkLink, link_id)
        assert link is not None and link.notification_message_id is None and link.notification_attempt_count == 0
        assert link.notification_state == ("SKIPPED" if retains_owner and stop_mode != "cancel" else "IDLE")

    retry = await http.post(f"{path}/retry", headers=ctx["headers"], json={"expected_revision": stopped_revision})
    if retains_owner:
        assert retry.status_code == 409
        assert await scheduler._next_work(set(), set()) is None
        kick.assert_not_called()
    else:
        assert retry.status_code == 200 and retry.json()["status"] == "DISPATCH", retry.text
        kick.assert_called_once_with(work_id, fast=True)


@pytest.mark.asyncio
@pytest.mark.parametrize("references", ["omitted", "empty", "mixed"])
@pytest.mark.parametrize("file_count", [1, 3])
async def test_multipart_upload_preserves_internal_references_and_uploaded_bytes(attachment_context, references, file_count):
    ctx = attachment_context
    identifier = str(uuid4())
    data = {"client_message_id": identifier, "text": "Synthetic attachments", "language": "en"}
    expected = [ctx["uri"]] if references == "mixed" else []
    if references != "omitted":
        data["resource_uris"] = json.dumps(expected)
    uploads = [(f"external-{index}.txt", f"Synthetic external attachment {index}".encode(), "text/plain")
               for index in range(file_count)]
    response = await ctx["client"].post(ctx["url"], headers=ctx["headers"], data=data,
        files=[("files", upload) for upload in uploads])
    assert response.status_code == 201, response.text
    message = response.json()
    assert message["resource_uris"] == expected
    assert message["text"] == data["text"]
    assert [file["name"] for file in message["files"]] == [upload[0] for upload in uploads]
    async with get_db_session() as db:
        stored = await db.get(Message, UUID(message["id"]))
        assert stored is not None and stored.resource_uris == expected
        hydrated = (await journal.hydrate_messages([stored]))[0]
        assert len(hydrated.files) == file_count
        from app.agent.contracts import WorkMessage
        from app.agent.conversation_context import message_prompt
        from app.file_share import resource_read

        current = WorkMessage.from_messenger(hydrated)
        prompt = message_prompt(current)
        by_name = {file.name: file for file in current.attachments}
        for name, content, _mime in uploads:
            attachment = by_name[name]
            assert attachment.uri in prompt
            assert await storage.read_bytes(attachment.id) == content
            read = await resource_read(ResourceContext(ctx["agent_id"], "internal"), attachment.uri)
            assert read.content == content.decode()
    reopened = await ctx["client"].get(f'/api/chat/rooms/{ctx["room_id"]}/messages', headers=ctx["headers"])
    assert reopened.status_code == 200, reopened.text
    assert any(item["id"] == message["id"] and item["resource_uris"] == expected
               and item["files"] == message["files"] for item in reopened.json()["items"])


@pytest.mark.asyncio
async def test_chat_attachment_remains_recallable_after_catalogue_binding_changes(attachment_context, monkeypatch):
    from app.agent import AgentContextRequest, AgentSnapshot, build_agent_run_context
    from app.file_share import annotate_catalogue_entry, refresh_known_tick
    from app.memory import search_memory_detailed
    from app.services import ServiceModel
    from app.connection import Connection

    monkeypatch.setattr("app.llm.transcription_service.transcribe_audio", AsyncMock(return_value=""))
    ctx = attachment_context
    response = await ctx["client"].post(ctx["url"], headers=ctx["headers"],
        data={"client_message_id": str(uuid4()), "text": "Synthetic musical recording"},
        files={"files": ("boreal-sonata.mp3", b"Synthetic audio metadata fixture", "audio/mpeg")})
    assert response.status_code == 201, response.text

    async def lookup(agent_id):
        return (await search_memory_detailed("boreal-sonata", agent_id=agent_id)).hits

    async with get_db_session() as db:
        original, = await lookup(ctx["agent_id"])
        uri, = original.item.urls
        await annotate_catalogue_entry(ResourceContext(ctx["agent_id"], "internal"), uri, "Synthetic cue")
        connection = await db.get(Connection, ctx["connection_id"])
        assert connection is not None
        tool = await db.get(ServiceModel, connection.service_id)
        assert tool is not None
        # A software update changes the connection schema, not the Chat file's identity.
        tool.connection_schema = {**tool.connection_schema, "description": "Updated synthetic schema"}
        await db.commit()
        assert not await lookup(ctx["agent_id"])

        await refresh_known_tick()
        restored, = await lookup(ctx["agent_id"])
        assert restored.item.id == original.item.id
        assert restored.item.urls == [uri]
        assert "Synthetic cue" in restored.excerpt
        assert not await lookup(ctx["other_agent_id"])

        prepared = await build_agent_run_context(AgentContextRequest(work_id=None,
            agent=AgentSnapshot(ctx["agent_id"], "synthetic-composer", "Synthetic", "Composer", "internal"),
            label="Conversation",
            objective=("Tu peux enfin écouter tes compositions ! Après plusieurs essais infructueux, "
                       "ce petit atelier nous permet maintenant de les découvrir ensemble."),
            fallback_history=({"role": "user", "text": "Voici un exemple : console://archive/boreal-sonata.mp3"},)))
        assert uri in prepared.memory_context

        connection.active = False
        await db.commit()
        await refresh_known_tick()
        assert not await lookup(ctx["agent_id"])


@pytest.mark.asyncio
@pytest.mark.parametrize("references, status", [
    ("malformed", 422), ("object", 422), ("non_string", 422), ("too_many", 422), ("denied", 403),
])
async def test_invalid_internal_references_publish_nothing_and_store_no_upload(attachment_context, references, status):
    ctx = attachment_context
    identifier = str(uuid4())
    payload = {"malformed": "[", "object": "{}", "non_string": "[123]",
        "too_many": json.dumps([ctx["uri"]] * 21), "denied": json.dumps([ctx["denied_uri"]])}[references]
    response = await ctx["client"].post(ctx["url"], headers=ctx["headers"],
        data={"client_message_id": identifier, "resource_uris": payload},
        files={"files": ("external.txt", b"Synthetic external attachment", "text/plain")})
    assert response.status_code == status, response.text
    assert not ctx["root"].exists() or not list(ctx["root"].rglob("*"))
    async with get_db_session() as db:
        assert await db.scalar(select(Message).where(Message.remote_message_id == identifier)) is None


@pytest.mark.asyncio
async def test_mcp_table_reopens_from_the_message_and_only_its_room_can_filter(attachment_context, monkeypatch):
    from app.chat import mcp_apps
    from app.conversation.contracts import ConversationOutcome
    from app.conversation.service import claim_next_round, complete_round
    from app.services.contracts import McpPresentation, McpTable

    ctx = attachment_context
    base = f'/api/chat/rooms/{ctx["room_id"]}/messages'
    response = await ctx["client"].post(base, headers=ctx["headers"], json={
        "client_message_id": str(uuid4()), "text": "Show synthetic stock", "language": "en",
    })
    assert response.status_code == 201, response.text
    table = McpTable(title="Stock", columns=["Site", "Count"], rows=[["Lyon", 18], ["Lille", 52]])
    presentation = McpPresentation(source="Sample", connection_id=89, service_id=71, tool_name="stock",
        resource_uri="ui://sample/stock", table=table)
    async with get_db_session():
        round_ = await claim_next_round("sample-stock-worker")
        assert round_ is not None
        assert await complete_round(round_.id, ConversationOutcome(text="Stock by site", mcp_presentations=(presentation,)),
                                    lease_token=round_.lease_token) == "SUCCEEDED"
    outbound = AsyncMock(return_value=McpTable(title="Stock", columns=table.columns, rows=[["Lyon", 18]]))
    monkeypatch.setattr(mcp_apps, "request_conversation_mcp_view", outbound)
    reopened = await ctx["client"].get(base, headers=ctx["headers"])
    reply = next(item for item in reopened.json()["items"] if item["text"] == "Stock by site")
    assert reply["mcp_presentations"] == [presentation.model_dump(mode="json")]
    outbound.assert_not_awaited()
    endpoint = f'{base}/{reply["id"]}/mcp-apps/{presentation.id}'
    wrong_room = endpoint.replace(str(ctx["room_id"]), str(uuid4()))
    denied = await ctx["client"].post(wrong_room, headers=ctx["headers"], json={"arguments": {"site": "Lyon"}})
    assert denied.status_code == 403
    outbound.assert_not_awaited()
    filtered = await ctx["client"].post(endpoint, headers=ctx["headers"], json={"arguments": {"site": "Lyon"}})
    assert filtered.status_code == 200, filtered.text
    assert filtered.json()["rows"] == [["Lyon", 18]]
    outbound.assert_awaited_once_with(presentation, agent_id=ctx["agent_id"], user_id=ctx["user_id"],
                                      room_id=ctx["room_id"], arguments={"site": "Lyon"})


@pytest.mark.asyncio
async def test_process_completion_attaches_real_resources_to_the_chat_reply(attachment_context):
    from app.connection import Connection
    from app.conversation.models import ConversationRound, ConversationProcessLink
    from app.conversation.service import claim_next_process_notification, deliver_process_notification
    from app.process import ProcessDefinition, ProcessRun

    ctx = attachment_context
    async with get_db_session() as db:
        document = await resource_create(ResourceContext(ctx["agent_id"], "internal"),
            "document://", "<p>Synthetic process report</p>".encode(), name="Process report")
        connection = await db.get(Connection, ctx["connection_id"])
        definition = ProcessDefinition(agent_id=ctx["agent_id"], service_id=connection.service_id,
            engine_process_id=uuid4().hex, label="Synthetic report")
        round_ = ConversationRound(room_id=ctx["room_id"], status="SUCCEEDED", delivery_state="DELIVERED", language="en")
        db.add_all([definition, round_])
        await db.flush()
        run = ProcessRun(process_id=definition.id, launcher_agent_id=ctx["agent_id"],
            engine_code="galaris", correlation_id=uuid4().hex, callback_token=uuid4().hex,
            status="success", input={}, engine_metadata={"native": {"summary": "Report ready."}},
            launch_snapshot={"process_label": definition.label, "definition": {"graph": {"schema_version": "galaris.bpmn/v2"}}},
            output={"count": {"type": "int", "value": 0},
                "file": {"type": "File", "value": ctx["uri"]},
                "report": {"type": "Document", "value": document.uri},
                "private": {"type": "File", "value": ctx["denied_uri"]}})
        db.add(run)
        await db.flush()
        link = ConversationProcessLink(round_id=round_.id, process_run_id=run.id, action_key="completed")
        db.add(link)
        await db.commit()
        assert await claim_next_process_notification() == link.id
        await deliver_process_notification(link.id)
        await db.refresh(link)
        message_id = str(link.notification_message_id)
        assert link.notification_state == "DELIVERED"
        assert await claim_next_process_notification() is None

    base = f'/api/chat/rooms/{ctx["room_id"]}/messages'
    reopened = await ctx["client"].get(base, headers=ctx["headers"])
    assert reopened.status_code == 200, reopened.text
    message = next(item for item in reopened.json()["items"] if item["id"] == message_id)
    assert message["resource_uris"] == [ctx["uri"], document.uri]
    assert "Report ready." in message["text"] and "count : 0" in message["text"]
    assert "private : Attachment unavailable" in message["text"]
    previews = await ctx["client"].get(f"{base}/{message_id}/previews", headers=ctx["headers"])
    assert previews.status_code == 200, previews.text
    assert {item["uri"] for item in previews.json()} == {ctx["uri"], document.uri}
    download = await ctx["client"].get(f"{base}/{message_id}/previews/content",
        headers=ctx["headers"], params={"uri": ctx["uri"]})
    assert download.status_code == 200, download.text
    assert download.content == b"Synthetic internal attachment"
    denied = await ctx["client"].get(f"{base}/{message_id}/previews/content",
        headers=ctx["headers"], params={"uri": ctx["denied_uri"]})
    assert denied.status_code == 404


@pytest.mark.asyncio
@pytest.mark.parametrize("explicit_files", [False, True])
async def test_draft_survives_requests_and_publishes_preuploaded_files_once(attachment_context, explicit_files):
    ctx = attachment_context
    client, headers = ctx['client'], ctx['headers']
    base = f"/api/chat/rooms/{ctx['room_id']}"
    key, message_key, mutation = str(uuid4()), str(uuid4()), str(uuid4())
    uploaded = await client.post(f'{base}/draft/files/{key}', headers=headers,
        files={'file': ('draft.txt', b'Synthetic unsent attachment', 'text/plain')})
    assert uploaded.status_code == 200, uploaded.text
    repeated = await client.post(f'{base}/draft/files/{key}', headers=headers,
        files={'file': ('draft.txt', b'Synthetic unsent attachment', 'text/plain')})
    assert repeated.json() == uploaded.json()
    content = {'client_message_id': message_key, 'text': 'Synthetic unsent text',
               'files': [uploaded.json()], 'resources': [], 'effort': 2}
    save = {'expected_revision': 0, 'mutation_key': mutation, 'content': content}
    saved = await client.put(f'{base}/draft', headers=headers, json=save)
    assert saved.status_code == 200, saved.text
    revision = saved.json()['revision']
    assert (await client.put(f'{base}/draft', headers=headers, json=save)).json() == saved.json()
    restored = await client.get(f'{base}/draft', headers=headers)
    assert restored.json()['content']['text'] == content['text']
    assert restored.json()['content']['files'] == [uploaded.json()]
    stale = await client.put(f'{base}/draft', headers=headers,
        json={**save, 'mutation_key': str(uuid4())})
    assert stale.status_code == 409
    body = {'client_message_id': message_key, 'text': content['text'], 'draft_revision': revision}
    if explicit_files:
        body['draft_file_keys'] = [key]
        body['client_message_id'] = str(uuid4())
        body['text'] = 'Local text changed after the last autosave'
    sent = await client.post(f'{base}/messages', headers=headers, json=body)
    assert sent.status_code == 201, sent.text
    assert len(sent.json()['files']) == 1
    assert sent.json()['files'][0]['name'] == 'draft.txt'
    file_id = sent.json()['files'][0]['id']
    assert (await client.get(f'{base}/files/{file_id}', headers=headers)).content == b'Synthetic unsent attachment'
    assert (await client.get(f'{base}/draft', headers=headers)).json() == {'revision': revision + 1, 'content': None}
    retry = await client.post(f'{base}/messages', headers=headers, json=body)
    assert retry.status_code == 201, retry.text
    assert retry.json()['id'] == sent.json()['id']
    assert len(retry.json()['files']) == 1
    assert (await client.put(f'{base}/draft', headers=headers, json=save)).status_code == 409


@pytest.mark.asyncio
async def test_draft_access_is_private_and_send_failure_keeps_snapshot(attachment_context):
    from core.user import UserModel
    ctx = attachment_context
    client, headers = ctx['client'], ctx['headers']
    base = f"/api/chat/rooms/{ctx['room_id']}"
    content = {'client_message_id': str(uuid4()), 'text': 'Synthetic private draft', 'files': []}
    saved = await client.put(f'{base}/draft', headers=headers,
        json={'expected_revision': 0, 'mutation_key': str(uuid4()), 'content': content})
    assert saved.status_code == 200, saved.text
    # Invalid reply is rejected by the real publication path, without clearing autosave.
    failed = await client.post(f'{base}/messages', headers=headers, json={
        'client_message_id': content['client_message_id'], 'draft_revision': saved.json()['revision'],
        'text': content['text'], 'reply_to_message_id': str(uuid4()),
    })
    assert failed.status_code == 422
    assert (await client.get(f'{base}/draft', headers=headers)).json() == saved.json()
    async with get_db_session() as db:
        other = UserModel(email=f'draft-outsider-{uuid4().hex}@example.test', display_name='Synthetic outsider',
            hashed_password='unused', is_active=True)
        db.add(other)
        await db.flush()
        token = create_access_token({'sub': other.email, 'user_id': other.id})
    denied = {'Authorization': f'Bearer {token}'}
    for method in ('get', 'put'):
        kwargs = {'json': {'expected_revision': 0, 'mutation_key': str(uuid4()), 'content': content}} if method == 'put' else {}
        response = await getattr(client, method)(f'{base}/draft', headers=denied, **kwargs)
        assert response.status_code == 403
    response = await client.post(f'{base}/draft/files/{uuid4()}', headers=denied,
        files={'file': ('private.txt', b'Synthetic private bytes', 'text/plain')})
    assert response.status_code == 403
    assert (await client.get(f'{base}/draft', headers=headers)).json() == saved.json()


@pytest.mark.asyncio
async def test_sent_revision_does_not_erase_newer_draft_and_removed_files_are_retired(attachment_context):
    from app.chat.draft_service import clear_sent_draft, read_draft
    from core.storage import StoredFile
    from app.chat.models import ChatDraftFile
    ctx = attachment_context
    client, headers = ctx['client'], ctx['headers']
    base = f"/api/chat/rooms/{ctx['room_id']}"
    key = str(uuid4())
    uploaded = await client.post(f'{base}/draft/files/{key}', headers=headers,
        files={'file': ('removed.txt', b'Synthetic removed bytes', 'text/plain')})
    assert uploaded.status_code == 200, uploaded.text
    content = {'client_message_id': str(uuid4()), 'text': 'First draft', 'files': [uploaded.json()]}
    first = await client.put(f'{base}/draft', headers=headers,
        json={'expected_revision': 0, 'mutation_key': str(uuid4()), 'content': content})
    assert first.status_code == 200, first.text
    async with get_db_session() as db:
        from app.chat.models import ChatDraft
        row = await db.scalar(select(ChatDraft).where(ChatDraft.room_id == ctx['room_id']))
        # Keep the first revision in this session's identity map while another
        # request commits a newer snapshot. A lock alone must not reuse stale ORM state.
        second = await client.put(f'{base}/draft', headers=headers, json={
            'expected_revision': first.json()['revision'], 'mutation_key': str(uuid4()),
            'content': {**content, 'text': 'More recent draft', 'files': []},
        })
        assert second.status_code == 200, second.text
        await clear_sent_draft(row.user_id, ctx['room_id'], first.json()['revision'])
        assert (await read_draft(row.user_id, ctx['room_id'])).content.text == 'More recent draft'
        assert await db.get(ChatDraftFile, UUID(key)) is None
        # The common storage lifecycle retired the unreferenced immutable file.
        files = list(await db.scalars(select(StoredFile).where(StoredFile.name == 'removed.txt')
            .execution_options(include_historized=True)))
        assert len(files) == 1 and files[0].deleted_at is not None


@pytest.mark.asyncio
async def test_drafts_are_unique_and_isolated_by_user_and_room(attachment_context):
    import asyncio
    from app.chat.draft_service import DraftContent, DraftWrite, read_draft, write_draft
    from app.chat.models import ChatDraft
    ctx = attachment_context
    base = f"/api/chat/rooms/{ctx['room_id']}"
    content = {'client_message_id': str(uuid4()), 'text': 'Concurrent draft'}
    responses = await asyncio.gather(*(ctx['client'].put(f'{base}/draft', headers=ctx['headers'],
        json={'expected_revision': 0, 'mutation_key': str(uuid4()), 'content': content}) for _ in range(2)))
    assert sorted(response.status_code for response in responses) == [200, 409]
    async with get_db_session() as db:
        first = await db.scalar(select(ChatDraft).where(ChatDraft.room_id == ctx['room_id']))
        _, second_user, _ = await _scope(db)
        await write_draft(second_user.id, ctx['room_id'], DraftWrite(expected_revision=0, mutation_key=uuid4(),
            content=DraftContent(client_message_id=uuid4(), text='Other user draft')))
        assert (await read_draft(first.user_id, ctx['room_id'])).content.text == 'Concurrent draft'
        assert (await read_draft(second_user.id, ctx['room_id'])).content.text == 'Other user draft'
        assert (await read_draft(second_user.id, uuid4())).content is None
        assert len(list(await db.scalars(select(ChatDraft).where(ChatDraft.room_id == ctx['room_id'])))) == 2


@pytest.mark.asyncio
async def test_local_message_publication_needs_no_successful_autosave(attachment_context):
    ctx = attachment_context
    base = f"/api/chat/rooms/{ctx['room_id']}"
    body = {'client_message_id': str(uuid4()), 'text': 'Synthetic immediate local message',
        'draft_revision': 0, 'draft_file_keys': []}
    first = await ctx['client'].post(f'{base}/messages', headers=ctx['headers'], json=body)
    assert first.status_code == 201, first.text
    repeated = await ctx['client'].post(f'{base}/messages', headers=ctx['headers'], json=body)
    assert repeated.status_code == 201 and repeated.json()['id'] == first.json()['id']
    assert first.json()['text'] == body['text']


@pytest.mark.asyncio
async def test_browser_sessions_keep_private_drafts_and_files_and_claim_legacy_once(attachment_context):
    from core.user import refresh_session_service

    ctx = attachment_context
    client = ctx['client']
    base = f"/api/chat/rooms/{ctx['room_id']}"
    key = str(uuid4())
    upload = await client.post(f'{base}/draft/files/{key}', headers=ctx['headers'],
        files={'file': ('legacy.txt', b'Synthetic legacy bytes', 'text/plain')})
    assert upload.status_code == 200, upload.text
    content = {'client_message_id': str(uuid4()), 'text': 'Synthetic legacy draft', 'files': [upload.json()]}
    saved = await client.put(f'{base}/draft', headers=ctx['headers'], json={
        'expected_revision': 0, 'mutation_key': str(uuid4()), 'content': content})
    assert saved.status_code == 200
    headers = []
    async with get_db_session():
        for _ in range(2):
            refresh = await refresh_session_service.create_refresh_session(ctx['user_id'])
            family = await refresh_session_service.family_for_token(refresh)
            token = create_access_token({'sub': ctx['user_email'], 'user_id': ctx['user_id'],
                'role_id': ctx['role_id'], 'session_family': family})
            headers.append({'Authorization': f'Bearer {token}'})
    first, second = headers
    adopted = await client.get(f'{base}/draft', headers=first)
    assert adopted.json() == saved.json()
    assert (await client.get(f'{base}/draft', headers=second)).json() == {'revision': 0, 'content': None}
    for auth, text in ((first, 'First session text'), (second, 'Second session text')):
        response = await client.put(f'{base}/draft', headers=auth, json={
            'expected_revision': adopted.json()['revision'] if auth == first else 0,
            'mutation_key': str(uuid4()), 'content': {**content, 'text': text,
                'files': [upload.json()] if auth == first else []}})
        assert response.status_code == 200, response.text
    assert (await client.get(f'{base}/draft', headers=first)).json()['content']['text'] == 'First session text'
    assert (await client.get(f'{base}/draft', headers=second)).json()['content']['text'] == 'Second session text'
    # Knowing another session's file key grants neither publication nor deletion.
    denied = await client.post(f'{base}/messages', headers=second, json={
        'client_message_id': str(uuid4()), 'text': 'Synthetic forbidden reference', 'draft_file_keys': [key]})
    assert denied.status_code == 409
    assert denied.json()['detail']['code'] == 'draft_file_unavailable'
    assert (await client.delete(f'{base}/draft/files/{key}', headers=second)).status_code == 204
    # An old draft cursor does not hold publication. Mix its durable bytes with a new upload.
    published = await client.post(f'{base}/attachments', headers=first, data={
        'client_message_id': str(uuid4()), 'text': 'Synthetic mixed publication',
        'draft_revision': adopted.json()['revision'], 'draft_file_keys': [key]},
        files={'files': ('fresh.txt', b'Synthetic fresh bytes', 'text/plain')})
    assert published.status_code == 201, published.text
    assert [item['name'] for item in published.json()['files']] == ['legacy.txt', 'fresh.txt']
    for item, expected in zip(published.json()['files'], (b'Synthetic legacy bytes', b'Synthetic fresh bytes'), strict=True):
        assert (await client.get(f"{base}/files/{item['id']}", headers=first)).content == expected
    assert (await client.get(f'{base}/draft', headers=first)).json()['content']['text'] == 'First session text'
    assert (await client.get(f'{base}/draft', headers=second)).json()['content']['text'] == 'Second session text'
