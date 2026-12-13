from __future__ import annotations

import asyncio
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from datetime import datetime, timedelta, timezone
import json
from types import SimpleNamespace
from unittest.mock import AsyncMock, MagicMock
from uuid import NAMESPACE_URL, UUID, uuid4, uuid5

import pytest
import httpx
import httpx2
from sqlalchemy import select, text as sql_text
from sqlalchemy.ext.asyncio import AsyncSession

from core.database import get_db_session
from app.agent.models import Agent, Title
from app.agent.contracts import AIMessage, AIResult, WorkingResource, WorkingSet
from app.connection.models import Connection
from app.conversation import service as conversation_service
from app.conversation import work_link_projection
from app.conversation import work_projection
from app.conversation.contracts import ConversationOutcome
from app.conversation.document_metadata import ConversationDocumentMetadata
from app.conversation.work_objective import PreparedWorkFields
from app.conversation.models import (
    ConversationProcessLink,
    ConversationRound,
    ConversationRoundAttempt,
    ConversationRoundMessage,
    ConversationWorkLink,
)
from app.conversation.service import (
    admit_message,
    build_turn,
    claim_next_process_notification,
    claim_next_work_notification,
    claim_next_round,
    claim_next_round_notification,
    complete_round,
    deliver_process_notification,
    deliver_round_notification,
    deliver_work_notification,
    fail_round,
    mark_effect_if_fresh,
    reconcile_terminal_round_llm_calls,
    renew_round_lease,
    round_attempt_succeeded,
)
from app.llm import LLMCall
from app.file_share import DeliveredResource
from app.messenger import (
    CONVERSATION_OUTPUT_PENDING_METADATA_KEY,
    CONVERSATION_ROUND_METADATA_KEY,
    WORK_REQUESTED_METADATA_KEY,
    WORK_REASONING_EFFORT_METADATA_KEY,
    Interaction,
    Message,
    MessengerUser,
    Room,
    message_sent,
)
from app.process.models import ProcessDefinition, ProcessRun
from app.work.models import Work, WorkAttempt, WorkAttemptStatus, WorkStatus
from app.work import parse_working_set
from app.topic import Topic
from app.services.models import Service
from tests.conftest import responses_sse  # noqa: F401


async def _scope(db: AsyncSession, *, user_id: int | None = None) -> tuple[Agent, Connection, Room]:
    suffix = uuid4().hex[:10]
    title = Title(label=f"Conversation {suffix}", gender="X")
    tool = Service(
        code=f"messenger-{suffix}",
        label="Conversation transport",
        description="",
        connection_schema={},
    )
    db.add_all([title, tool])
    await db.flush()
    agent = Agent(
        user_id=user_id,
        title_id=title.id,
        first_name="Conversation",
        last_name="Test",
        code=f"conversation-{suffix}",
        agent_driver="hermes",
    )
    db.add(agent)
    await db.flush()
    connection = Connection(service_id=tool.id, agent_id=agent.id, active=True)
    db.add(connection)
    await db.flush()
    room = Room(
        id=uuid5(NAMESPACE_URL, f"{connection.id}:room-7"),
        connection_id=connection.id,
        external_id="room-7",
        label="Room 7",
        kind="direct",
        conversation_type="text",
    )
    db.add(room)
    await db.flush()
    return agent, connection, room


@pytest.mark.asyncio
@pytest.mark.parametrize("change", ["resource", "checkpoint", "objective", "terminal"])
async def test_amendment_after_concurrent_update_keeps_one_work(db, monkeypatch, change):
    from app.conversation.mcp import work_submit
    from app.conversation import mcp
    from app.conversation.contracts import ConversationTurn
    from app.work.working_set import upsert_working_resource
    from app.work.models import WorkAmendment
    from app.services import McpToolContext

    agent, connection, room = await _scope(db)
    work = Work(label="Report", objective="<p>Prepare the report.</p>",
                status=WorkStatus.CREATE, agent_id=agent.id,
                messenger_connection_id=connection.id, message_group_id=str(room.id))
    db.add(work)
    await db.commit()
    revision = work.revision
    snapshot = await conversation_service.linked_work_snapshot(room.id)
    assert snapshot[0]["work_id"] == str(work.id)
    turn = ConversationTurn(room_id=room.id, round_id=uuid4(), agent_id=agent.id,
        language="fr", objective="Ajoute un PDF au rapport", messages=(),
        messaging_context={"connection_id": connection.id, "room_id": str(room.id)},
        linked_work=snapshot)
    if change == "resource":
        await upsert_working_resource(work.id, WorkingResource(
            resource_type="artifact", role="source", reference="https://example.test/source"))
    elif change == "checkpoint":
        work.data = {"_agent_run_checkpoint": {"driver_code": "internal",
            "runtime_run_id": "synthetic-run", "status": "interrupted",
            "data": {"version": 4, "resume_safe": True, "receipt": "confirmed"}}}
    elif change == "objective":
        work.objective = "<p>Prepare a different report.</p>"
    else:
        work.status = WorkStatus.SUCCESS
    await db.commit()
    assert work.revision > revision
    create = AsyncMock(return_value={"created": True})
    monkeypatch.setattr(mcp, "_create_conversation_work", create)
    monkeypatch.setattr("app.work.scheduler.wake", lambda *_: None)
    ctx = McpToolContext(agent_id=agent.id, runtime="internal", resources={"conversation_turn": turn})
    result = await work_submit(ctx, objective="Ajouter une version PDF.",
        disposition="AMEND_QUEUED", target_work_id=str(work.id), expected_revision=revision)

    create.assert_not_awaited()
    assert result["created"] is False
    if change in {"resource", "checkpoint"}:
        assert result["amended"] is True
        assert "Ajouter une version PDF." in work.objective
        # Redelivery of the same action uses its receipt even with the old revision.
        again = await work_submit(ctx, objective="Ajouter une version PDF.",
            disposition="AMEND_QUEUED", target_work_id=str(work.id), expected_revision=revision)
        assert again["amended"] is False
        assert len(list(await db.scalars(select(WorkAmendment).where(WorkAmendment.work_id == work.id)))) == 1
        if change == "checkpoint":
            assert work.data["_agent_run_checkpoint"]["data"]["receipt"] == "confirmed"
        else:
            assert parse_working_set(work).active()[0].reference == "https://example.test/source"
    else:
        assert result["amended"] is False
        assert result["conflict"] == "amendment_revision_changed"
        assert "Ajouter une version PDF." not in work.objective
        if change == "objective":
            # A fresh decision against the returned revision must not become stuck
            # just because resource registration progressed once more meanwhile.
            reviewed_revision = result["revision"]
            await upsert_working_resource(work.id, WorkingResource(
                resource_type="artifact", role="source", reference="https://example.test/reviewed"))
            await db.commit()
            reconsidered = await work_submit(ctx, objective="Ajouter une version PDF.",
                disposition="AMEND_QUEUED", target_work_id=str(work.id), expected_revision=reviewed_revision)
            assert reconsidered["amended"] is True
            assert "different report" in work.objective
            assert "Ajouter une version PDF." in work.objective
            create.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("blocker", ["missing", "incomplete", "terminal", "failed", "plan", "remote_checkpoint", "starting"])
async def test_failed_amendment_preserves_target_and_explicit_new_work_is_idempotent(db, monkeypatch, blocker):
    from app.conversation import mcp
    from app.services import McpToolContext

    agent, connection, room = await _scope(db)
    document = f"document://{uuid4()}"
    original = Work(
        label="Rapport existant", objective=f"<p>Ajouter un graphique au rapport {document}.</p>",
        agent_id=agent.id, messenger_connection_id=connection.id,
        message_group_id=str(room.id),
        status=(WorkStatus.SUCCESS if blocker == "terminal" else
                WorkStatus.ERROR if blocker == "failed" else WorkStatus.PLAN),
        last_error="Source unavailable" if blocker == "failed" else None,
        execution_result={"prompt": "", "result": "Source unavailable", "success": False}
        if blocker == "failed" else None,
        plan={"steps": [{"label": "Analyse"}]} if blocker == "plan" else None,
        lease_token=uuid4() if blocker in {"remote_checkpoint", "starting"} else None,
        data={"_agent_run_checkpoint": {"driver_code": "hermes", "runtime_run_id": "synthetic-run",
            "status": "running", "data": {}}} if blocker == "remote_checkpoint" else None,
    )
    db.add(original)
    request = (f"Refais le graphique de {document} avec une source disponible."
               if blocker == "failed" else f"Ajouter un glossaire à {document}.")
    message = await _message(db, connection, room, 1, request)
    await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("amendment-worker")
    turn = await build_turn(round_.id, lease_token=round_.lease_token)
    await db.commit()
    original_state = (original.revision, original.status, original.objective, original.plan, original.lease_token, original.data)
    original_failure = (original.last_error, original.execution_result, original.attempt_count)
    generate = AsyncMock(return_value=PreparedWorkFields("Rapport", f"<p>{request} Préserver le contenu existant.</p>", 0.0))
    cancel = MagicMock()
    monkeypatch.setattr("app.work.scheduler.cancel", cancel)
    monkeypatch.setattr(mcp, "generate_work_fields", generate)
    monkeypatch.setattr("app.work.work_service.publish_created", AsyncMock())
    monkeypatch.setattr("app.work.runner.go_next", lambda *_: None)
    ctx = McpToolContext(agent_id=agent.id, runtime="internal", resources={"conversation_turn": turn})

    result = await mcp.work_submit(
        ctx, objective="Ajouter une synthèse.", disposition="AMEND_CURRENT",
        target_work_id=str(uuid4() if blocker == "missing" else original.id),
        expected_revision=None if blocker == "incomplete" else original.revision,
    )

    assert result["action"] == "CONFLICT"
    assert result["created"] is False and result["amended"] is False
    assert result["conflict"] == {
        "missing": "amendment_target_unavailable", "incomplete": "incomplete_amendment_target",
        "terminal": "amendment_no_longer_safe", "failed": "amendment_no_longer_safe",
        "plan": "amendment_no_longer_safe",
        "remote_checkpoint": "amendment_no_longer_safe", "starting": "amendment_no_longer_safe",
    }[blocker]
    generate.assert_not_awaited()
    await db.refresh(original)
    await db.refresh(round_)
    assert (original.revision, original.status, original.objective, original.plan, original.lease_token, original.data) == original_state
    assert round_.effect_started is False
    assert len(list(await db.scalars(select(Work).where(Work.agent_id == agent.id)))) == 1

    created = await mcp.work_submit(
        ctx, objective=request, disposition="CREATE_NEW",
    )
    repeated = await mcp.work_submit(
        ctx, objective=request, disposition="CREATE_NEW",
    )
    assert created["created"] is True and repeated["created"] is False
    assert created["resource_uri"] == repeated["resource_uri"]
    generate.assert_not_awaited()
    assert len(list(await db.scalars(select(Work).where(Work.agent_id == agent.id)))) == 2
    await db.refresh(original)
    assert (original.revision, original.status, original.objective, original.plan, original.lease_token, original.data) == original_state
    cancel.assert_not_called()
    assert (original.last_error, original.execution_result, original.attempt_count) == original_failure
    successor = await db.scalar(select(Work).where(Work.agent_id == agent.id, Work.id != original.id))
    assert successor.status == WorkStatus.CREATE and successor.lease_token is None
    assert document in successor.objective


@pytest.mark.asyncio
async def test_voice_amendment_refusal_leaves_remote_work_running_and_new_work_queued(db, monkeypatch):
    from app.agent import submit_realtime_work
    from app.work import scheduler

    agent, connection, room = await _scope(db)
    document = f"document://{uuid4()}"
    original = Work(label="Chart", objective=f"<p>Add a chart to {document}.</p>",
        status=WorkStatus.EXEC, agent_id=agent.id, message_group_id=str(room.id),
        lease_token=uuid4(), data={"_agent_run_checkpoint": {"driver_code": "hermes",
            "runtime_run_id": "synthetic-voice-run", "status": "running", "data": {}}})
    db.add(original)
    await db.commit()
    original_state = (original.revision, original.objective, original.lease_token, original.data)
    cancel = MagicMock()
    monkeypatch.setattr(scheduler, "cancel", cancel)
    monkeypatch.setattr(scheduler, "wake", lambda *_, **__: None)
    args = dict(agent_id=agent.id, conversation_id=str(room.id), transport_kind="test",
        language="en", label="Glossary", objective=f"<p>Add a glossary to {document}.</p>")
    refused = await submit_realtime_work(**args, disposition="AMEND_CURRENT",
        target_work_id=original.id, expected_revision=original.revision)
    assert refused["action"] == "CONFLICT" and not refused["created"]
    assert len(list(await db.scalars(select(Work).where(Work.agent_id == agent.id)))) == 1
    created = await submit_realtime_work(**args, disposition="CREATE_NEW")
    assert created["created"]
    successor = await db.scalar(select(Work).where(Work.agent_id == agent.id, Work.id != original.id))
    assert successor.status == WorkStatus.CREATE and successor.lease_token is None
    # Exercise the real external driver's concurrency ceiling with the existing live lease.
    assert await scheduler._claim_locked_work(db, work_id=successor.id, status=successor.status,
        agent_id=agent.id, priority=0, now=datetime.now(timezone.utc)) is None
    await db.refresh(original)
    assert original.status == WorkStatus.EXEC
    assert (original.revision, original.objective, original.lease_token, original.data) == original_state
    cancel.assert_not_called()


@pytest.mark.asyncio
@pytest.mark.parametrize("transport", ["text", "voice"])
async def test_explicit_replacement_admits_one_waiting_successor_and_keeps_independent_work(db, monkeypatch, transport):
    from app.conversation import mcp
    from app.agent import submit_realtime_work
    from app.work import reconcile_replacements
    from app.services import McpToolContext

    agent, connection, room = await _scope(db)
    original = Work(label="Initial", objective="<p>Ancien rapport.</p>", status=WorkStatus.CREATE,
        agent_id=agent.id, messenger_connection_id=connection.id if transport == "text" else None,
        message_group_id=str(room.id) if transport == "text" else room.external_id)
    independent = Work(label="Independent", status=WorkStatus.CREATE, agent_id=agent.id)
    db.add_all([original, independent])
    message = await _message(db, connection, room, 1, "Remplace ce travail par un bilan corrigé.")
    await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("replace-worker")
    turn = await build_turn(round_.id, lease_token=round_.lease_token)
    await db.commit()
    revision = original.revision
    original_id = original.id
    monkeypatch.setattr(mcp, "generate_work_fields", AsyncMock(return_value=PreparedWorkFields(
        "Bilan corrigé", "<p>Préparer le bilan corrigé.</p>", 0.0)))
    monkeypatch.setattr("app.work.work_service.publish_created", AsyncMock())
    monkeypatch.setattr("app.work.runner.go_next", lambda *_, **__: None)
    monkeypatch.setattr("app.work.scheduler.wake", lambda *_, **__: None)
    ctx = McpToolContext(agent_id=agent.id, runtime="internal", resources={"conversation_turn": turn})
    async def submit():
        if transport == "text":
            return await mcp.work_submit(ctx, disposition="REPLACE",
                objective="Préparer le bilan corrigé.", target_work_id=str(original_id), expected_revision=revision)
        return await submit_realtime_work(agent_id=agent.id, disposition="REPLACE",
            objective="Préparer le bilan corrigé.", label="Bilan", conversation_id=room.external_id,
            transport_kind="test", language="fr", target_work_id=original_id, expected_revision=revision)
    first, repeated = await submit(), await submit()
    assert first["created"] is True and repeated["created"] is False
    assert first["action"] == "REPLACE"
    assert first["replacement"]["state"] == "pending"
    work_items = list(await db.scalars(select(Work).where(Work.agent_id == agent.id)))
    assert len(work_items) == 3
    successor = next(item for item in work_items if item.source_work_id == original.id)
    assert successor.paused and successor.status == WorkStatus.CREATE
    assert original.status == WorkStatus.ERROR
    assert independent.status == WorkStatus.CREATE and not independent.paused
    await reconcile_replacements()
    await db.refresh(successor)
    assert not successor.paused
    assert successor.data["_replacement"]["state"] == "confirmed"


@pytest.mark.asyncio
@pytest.mark.parametrize("origin", ["text", "voice"])
@pytest.mark.parametrize("target_kind", ["document", "folder"])
async def test_continuation_admission_preserves_resolved_writes_in_child_scope(committed_database, monkeypatch, origin, target_kind):
    from app.agent import AgentRunContext, EffectDescriptorV1, parse_scope
    from app.conversation import ConversationTurn, mcp, work_objective
    from app.work import WorkCreate, work_service
    from app.work.agent_adapter import SqlAlchemyAgentWorkAdapter
    from app.agent import AgentManagementScope
    from app.document import document_tags
    from app.document.schemas import DocumentTagWrite
    from app.document.tests.test_sharing_inheritance import document, rule
    from core.user import UserModel

    ledger, unrelated = f"document://{uuid4()}", f"document://{uuid4()}"
    request = ("Update the obsolete documents in the same synthetic folder."
        if target_kind == "folder" else "Continue the next synthetic batch using the same tracking document.")
    quote = f"Tracking document: {ledger}"
    monkeypatch.setattr(work_objective, "llm_service", SimpleNamespace(
        get_profile_llm=AsyncMock(return_value=SimpleNamespace(id=42))))
    monkeypatch.setattr(work_objective.params_service, "get_or_default", AsyncMock(return_value="Prepare the work item."))

    async def infer(**kwargs):
        output = work_objective._GeneratedWorkFields.model_validate({
            "label": "Next batch", "objective": f"<p>Update {ledger}; leave {unrelated} untouched.</p>",
            "write_targets": [{"target": ledger, "request_quote": request,
                "context_quote": f"The selected working folder is {ledger}" if target_kind == "folder" else quote}],
        })
        return SimpleNamespace(output=kwargs["output_validator"](output), cost=0.0)

    monkeypatch.setattr(work_objective, "run_structured", infer)
    monkeypatch.setattr(work_service, "publish_created", AsyncMock())
    monkeypatch.setattr("app.work.runner.go_next", lambda *_: None)
    async with get_db_session() as db:
        user = UserModel(email=f"continuation-{uuid4().hex}@example.test", hashed_password="synthetic")
        db.add(user)
        await db.flush()
        agent, connection, room = await _scope(db, user_id=user.id)
        write_uri = ledger
        if target_kind == "folder":
            folder = await document_tags.write_tag(user.id, DocumentTagWrite(name="Synthetic project", parent_id=None))
            management = AgentManagementScope(user_id=user.id, agent_ids=frozenset({agent.id}))
            item = await document(agent, user, "Synthetic obsolete note")
            await document_tags.move_document(management, item.id, folder.id)
            await rule(folder, management, [("agent", agent.id, True)])
            ledger, write_uri = f"document://folders/{folder.id}/", f"document://{item.id}"
            quote = f"Working folder: {ledger}"
        monkeypatch.setattr(work_objective, "build_agent_run_context", AsyncMock(return_value=AgentRunContext(
            continuity_context=f"{quote}\nUnrelated resource: {unrelated}",
        )))
        round_ = ConversationRound(room_id=room.id, status="RUNNING", language="en")
        db.add(round_)
        await db.flush()
        turn = ConversationTurn(room_id=room.id, round_id=round_.id, agent_id=agent.id, language="en",
            objective=request, source_request=request, messages=(), origin=origin,
            messaging_context={"connection_id": connection.id, "room_id": str(room.id), "platform": "internal"})
        result = await mcp.admit_background_work(turn, request, forced_route="EXEC", forced_effort="high")
        repeated = await mcp.admit_background_work(turn, request, forced_route="EXEC", forced_effort="high")
        assert repeated["id"] == result["id"] and repeated["created"] is False
        root = await db.get(Work, UUID(result["id"]))
        scope = parse_scope(root.data)
        assert scope.requirements[0].source_reference == f"galaris://{origin}/{round_.id}"
        assert root.data["_resolved_write_targets"][0]["request_quote"] == request
        assert root.data["_resolved_write_targets"][0]["context_quote"] == (ledger if target_kind == "folder" else quote)
        child = await work_service.create(WorkCreate(parent_id=root.id, agent_id=agent.id, label="Inventory",
            objective="<p>Record the inventory.</p>", data={"_resolved_write_targets": [{"target": unrelated}]}))
        assert parse_scope(child.data) == scope
        child_id, agent_id = child.id, agent.id
    adapter = SqlAlchemyAgentWorkAdapter()
    for target, capability, kind, expected in (
        (write_uri, "file.write", "mutate", "allow"),
        (unrelated, "file.write", "mutate", "clarify"),
        (write_uri, "file.delete", "delete", "clarify"),
        (write_uri, "messenger.send", "transport", "clarify"),
    ):
        decision = await adapter.record_scope_preflight(child_id, agent_id=agent_id,
            descriptor=EffectDescriptorV1(capability=capability, kind=kind, target_arguments=("uri",)),
            tool_name="synthetic_effect", arguments={"uri": target})
        assert decision.decision == expected
    if target_kind == "folder":
        from fastmcp import Client
        from app.agent.work_port import work_port
        from app.work.tests.test_execution_scope import _native_creation_server

        monkeypatch.setattr(work_port, "record_scope_preflight", adapter.record_scope_preflight)
        server = await _native_creation_server(child_id, agent_id, {"file_sharing": ["file_read", "file_edit"]})
        async with Client(server) as client:
            original = json.loads((await client.call_tool("file_read", {"uri": write_uri})).content[0].text)
            edited = await client.call_tool("file_edit", {"uri": write_uri, "start_line": 1, "end_line": 1,
                "content": "<p>Updated synthetic content</p>", "expected_revision": original["revision"]}, raise_on_error=False)
            assert not edited.is_error, edited
            reopened = json.loads((await client.call_tool("file_read", {"uri": write_uri})).content[0].text)
            assert "Updated synthetic content" in reopened["content"]
            assert reopened["revision"] > original["revision"]


async def _message(
    db: AsyncSession,
    connection: Connection,
    room: Room,
    sequence: int,
    text: str,
) -> Message:
    sender_id = uuid5(NAMESPACE_URL, f"{connection.service_id}:human-42")
    sender = await db.get(MessengerUser, sender_id)
    if sender is None:
        sender = MessengerUser(
            id=sender_id,
            service_id=connection.service_id,
            external_id="human-42",
            display_name="Nicolas",
        )
        db.add(sender)
        await db.flush()
    message = Message(
        id=uuid4(),
        connection_id=connection.id,
        service_id=connection.service_id,
        platform="telegram",
        remote_message_id=f"message-{sequence}-{uuid4()}",
        direction="inbound",
        messenger_room_id=room.id,
        messenger_user_id=sender.id,
        room_id=room.external_id,
        user_id=sender.external_id,
        text=text,
        created_at=datetime.fromtimestamp(sequence, tz=timezone.utc),
    )
    db.add(message)
    await db.flush()
    message.sender = sender
    message.room = room
    return message


@pytest.mark.asyncio
@pytest.mark.parametrize("effect_started", [False, True])
async def test_input_during_approval_is_admitted_and_supersedes_stale_context(db, effect_started):
    agent, connection, room = await _scope(db)
    initial = await _message(db, connection, room, 1, "Prepare the synthetic lesson")
    await admit_message(initial, agent_id=agent.id, connection_id=connection.id, language="en")
    previous = await claim_next_round("synthetic-worker")
    assert previous is not None
    previous.status = "WAITING_APPROVAL"
    previous.effect_started = effect_started
    await db.commit()
    incoming = await _message(db, connection, room, 2, "The classification is resolved. Use the new lesson instructions.")
    assert await admit_message(incoming, agent_id=agent.id, connection_id=connection.id, language="en")
    assert not await admit_message(incoming, agent_id=agent.id, connection_id=connection.id, language="en")
    await db.refresh(previous)
    assert previous.status == "SUPERSEDED"
    resumed = await claim_next_round("synthetic-successor")
    assert resumed is not None and resumed.id != previous.id
    turn = await build_turn(resumed.id, lease_token=resumed.lease_token)
    assert "The classification is resolved" in str(turn.messages)
    assert turn.pending_interactions == ()


def _install_messenger(
    monkeypatch: pytest.MonkeyPatch,
    db: AsyncSession,
    connection: Connection,
    room: Room,
    sent: list[tuple[UUID | str, str]],
    transaction_states: list[bool] | None = None,
    publish_events: list[bool] | None = None,
) -> None:
    connection_id = connection.id
    service_id = connection.service_id
    canonical_room_id = room.id
    external_room_id = room.external_id

    class LocalMessenger:
        async def send_to_room(
            self,
            room_id: UUID | str,
            text: str,
            *,
            publish_event: bool = True,
            journal_metadata: dict[str, object] | None = None,
            release_dispatch_transaction: bool = False,
        ) -> Message:
            if transaction_states is not None:
                transaction_states.append(db.in_transaction())
            if publish_events is not None:
                publish_events.append(publish_event)
            sent.append((room_id, text))
            message = Message(
                id=uuid4(),
                connection_id=connection_id,
                service_id=service_id,
                platform="telegram",
                remote_message_id=f"outbound-{uuid4()}",
                direction="outbound",
                messenger_room_id=canonical_room_id,
                room_id=external_room_id,
                text=text,
                metadata_=dict(journal_metadata or {}),
            )
            db.add(message)
            await db.flush()
            return message

    async def get_messenger(requested_connection_id: int) -> LocalMessenger:
        assert requested_connection_id == connection_id
        return LocalMessenger()

    import app.messenger as messenger_package

    monkeypatch.setattr(messenger_package, "get_messenger", get_messenger)


@pytest.mark.parametrize(
    ("error", "expected_reason"),
    [
        ("HTTP 429: rate limit exceeded", "quota ou d’une limite de débit"),
        ("HTTP 401: invalid API key", "authentification ou de ses autorisations"),
        ("request timed out", "expiration du délai"),
        (
            "Conversation model 7 is unavailable",
            "absent, indisponible ou mal configuré",
        ),
        (
            "finish_reason=length",
            "interrompu sa réponse avant qu’elle soit complète",
        ),
        (
            "HTTP 503 Service Unavailable",
            "temporairement indisponible ou inaccessible",
        ),
        ("unexpected failure", "erreur technique interne"),
    ],
)
def test_degraded_response_includes_the_llm_error_and_explains_its_nature(
    error: str,
    expected_reason: str,
) -> None:
    text = conversation_service._degraded_response(language="fr", error=error)

    assert expected_reason in text
    assert error in text


def test_degraded_response_redacts_credentials_from_the_llm_error() -> None:
    text = conversation_service._degraded_response(
        language="fr",
        error=(
            "HTTP 401 api_key=sk-live-secret123 password=hunter2 "
            "Authorization: Bearer opaque-credential"
        ),
    )

    assert "HTTP 401" in text
    assert "sk-live-secret123" not in text
    assert "hunter2" not in text
    assert "opaque-credential" not in text
    assert text.count("[redacted]") >= 3


@pytest.mark.asyncio
async def test_failed_round_notification_includes_the_latest_llm_error(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "bonjour")
    assert await admit_message(
        message,
        agent_id=agent.id,
        connection_id=connection.id,
        language="fr",
    )
    first = await claim_next_round("failure-worker-1")
    assert first is not None
    await fail_round(first.id, "first provider failure", lease_token=first.lease_token)
    second = await claim_next_round("failure-worker-2")
    assert second is not None
    await fail_round(second.id, "HTTP 503: model backend unavailable", lease_token=second.lease_token)

    sent: list[tuple[UUID | str, str]] = []
    transaction_states: list[bool] = []
    _install_messenger(
        monkeypatch,
        db,
        connection,
        room,
        sent,
        transaction_states,
    )
    assert await claim_next_round_notification() == second.id
    await deliver_round_notification(second.id)

    assert len(sent) == 1
    assert transaction_states == [False]
    assert "Nature du problème" in sent[0][1]
    assert (
        "HTTP 503: model backend unavailable"
        in sent[0][1]
    )


@pytest.mark.asyncio
async def test_admission_prefers_requester_language_and_refreshes_pending_round(db):
    from core.user.models import User

    agent, connection, room = await _scope(db)
    user = User(email=f"language-{uuid4().hex}@example.test", hashed_password="unused", language="fr")
    db.add(user)
    await db.flush()
    first = await _message(db, connection, room, 1, "Hello")
    first.requester_user_id = user.id
    assert await admit_message(first, agent_id=agent.id, connection_id=connection.id, language="en")
    round_ = await db.scalar(select(ConversationRound).where(ConversationRound.room_id == room.id))
    assert round_.language == "fr"

    user.language = "zh"
    second = await _message(db, connection, room, 2, "Continue")
    second.requester_user_id = user.id
    assert await admit_message(second, agent_id=agent.id, connection_id=connection.id, language="en")
    await db.refresh(round_)
    assert round_.language == "zh"


@pytest.mark.asyncio
@pytest.mark.parametrize("bounded", [False, True])
async def test_admission_uses_only_canonical_room_messages_and_is_idempotent(
    db: AsyncSession,
    bounded: bool,
) -> None:
    agent, connection, room = await _scope(db)
    first = await _message(db, connection, room, 1, "premier")
    latest_text = "dernier" + (" complément" * 2000 if bounded else "")
    second = await _message(db, connection, room, 2, latest_text)

    assert await admit_message(first, agent_id=agent.id, connection_id=connection.id)
    assert await admit_message(second, agent_id=agent.id, connection_id=connection.id)
    assert not await admit_message(second, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("test-worker")
    assert round_ is not None
    assert round_.room_id == room.id
    links = list(
        (
            await db.scalars(
                select(ConversationRoundMessage)
                .where(ConversationRoundMessage.round_id == round_.id)
                .order_by(ConversationRoundMessage.sequence)
            )
        ).all()
    )
    assert [(link.message_id, link.role, link.sequence) for link in links] == [
        (first.id, "input", 1),
        (second.id, "input", 2),
    ]
    turn = await build_turn(round_.id, lease_token=round_.lease_token)
    assert turn.room_id == room.id
    assert "premier" in turn.source_request
    assert latest_text in turn.source_request
    assert turn.omitted_input_count == (1 if bounded else 0)
    if not bounded:
        # With no resolved contact, remote sender names no longer label model input.
        assert turn.objective == "[Interlocutor] premier\n[Interlocutor] dernier"


@pytest.mark.asyncio
@pytest.mark.parametrize("provider_outcome", ["success", "invalid", "unavailable"])
async def test_internal_messenger_turn_exposes_background_work_admission(
    inference_db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
    provider_outcome: str,
    responses_sse,
) -> None:
    from app.llm import LlmProfile
    from app.llm.provider_models import LLM, LLMProvider
    from app.work import runner

    db = inference_db
    agent, connection, room = await _scope(db)
    # Fresh test databases already contain the installation's OpenRouter proposal.
    provider = (await db.scalars(select(LLMProvider).where(
        LLMProvider.catalog_code == "openrouter",
    ))).one()
    provider.api_key = "test-key"
    llm = LLM(code=f"admission-{uuid4()}", label="DeepSeek", llm_name="deepseek/deepseek-v4-flash-0731",
        provider=provider, cost_per_input_token=0, cost_per_output_token=0)
    db.add(llm)
    await db.flush()
    profile = LlmProfile(label="Admission", text_standard_llm_id=llm.id)
    db.add(profile)
    await db.flush()
    agent.profile_id = profile.id
    source_request = (
        "Crée un tableau filtrable de planètes fictives.\n"
        "Conserve les valeurs < 7 & la colonne « phase » ; exporte aussi en CSV."
    )
    message = await _message(db, connection, room, 1, source_request)
    message.platform = "internal"
    await db.flush()

    requests = []
    # The provider omits constraints: admission must preserve the source independently.
    objective = "<p>Utiliser le catalogue fictif joint pour créer le tableau.</p>"

    async def upstream(_transport, request):
        assert request.url.host == "openrouter.ai"
        body = json.loads(request.content)
        requests.append(body)
        assert body["tool_choice"] == "required"
        assert body["stream"] is True
        if provider_outcome == "unavailable":
            return httpx.Response(503, json={"error": {"message": "Provider unavailable"}})
        tool = next(tool for tool in body["tools"] if tool["type"] == "function")
        # Exercise output validation inside the actual admission workflow.
        return httpx.Response(200, headers={"content-type": "text/event-stream"}, content=responses_sse({"id": f"resp-{len(requests)}", "object": "response",
            "created_at": 1, "status": "completed", "model": llm.llm_name,
            "output": [{"id": f"fc-{len(requests)}", "type": "function_call",
                "call_id": f"call-{len(requests)}", "name": tool["name"],
                "arguments": json.dumps({"label": "Catalogue fictif",
                    "objective": "" if len(requests) == 1 or provider_outcome == "invalid" else objective}), "status": "completed"}]}))

    async def unexpected_network(*args, **kwargs):
        pytest.fail("Admission must only contact the simulated provider")

    monkeypatch.setattr(httpx.AsyncHTTPTransport, "handle_async_request", upstream)
    monkeypatch.setattr(httpx2.AsyncHTTPTransport, "handle_async_request", unexpected_network)
    wakeups = []
    monkeypatch.setattr(runner, "go_next", wakeups.append)

    assert await admit_message(
        message,
        agent_id=agent.id,
        connection_id=connection.id,
        language="fr",
    )
    round_ = await claim_next_round("chat-worker")
    assert round_ is not None

    turn = await build_turn(round_.id, lease_token=round_.lease_token)

    assert turn.messaging_context["platform"] == "internal"
    assert turn.admit_background_work is not None
    assert turn.linked_work == ()
    assert turn.pending_interactions == ()

    if provider_outcome != "success":
        from pydantic_ai.exceptions import ModelHTTPError, UnexpectedModelBehavior

        error_type = ModelHTTPError if provider_outcome == "unavailable" else UnexpectedModelBehavior
        with pytest.raises(error_type):
            await turn.admit_background_work(turn.objective)
        assert len(requests) == (1 if provider_outcome == "unavailable" else 3)
        assert await db.scalar(select(ConversationWorkLink).where(ConversationWorkLink.round_id == round_.id)) is None
        assert await db.scalar(select(Work).where(Work.agent_id == agent.id)) is None
        assert wakeups == []
        return

    created = await turn.admit_background_work(turn.objective)
    repeated = await turn.admit_background_work(turn.objective)
    assert created["created"] is True
    assert repeated["created"] is False
    assert len(requests) == 2
    work_link = await db.scalar(select(ConversationWorkLink).where(ConversationWorkLink.round_id == round_.id))
    assert work_link is not None
    work = await db.get(Work, work_link.work_id)
    assert work is not None
    from core.util import visible_text

    assert source_request in visible_text(work.objective)
    assert visible_text(objective) in visible_text(work.objective)
    assert "&lt; 7 &amp;" in work.objective
    assert work.messages is None
    assert work.data["objective_is_standalone"] is True
    assert source_request in visible_text(work.data["_original_demand"])
    assert work.label == "Catalogue fictif"
    assert work.status == WorkStatus.CREATE
    assert wakeups == [work.id]
    calls = list((await db.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_.id))).all())
    assert len(calls) == 2
    assert all(call.status == "completed" for call in calls)


@pytest.mark.asyncio
@pytest.mark.parametrize(
    ("metadata", "expected_effort"),
    [
        ({WORK_REQUESTED_METADATA_KEY: True}, None),
        (
            {
                WORK_REQUESTED_METADATA_KEY: True,
                WORK_REASONING_EFFORT_METADATA_KEY: "xhigh",
            },
            "xhigh",
        ),
    ],
)
async def test_build_turn_exposes_hidden_work_request_and_optional_reasoning_override(
    db: AsyncSession,
    metadata: dict[str, object],
    expected_effort: str | None,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "Analyse le rapport")
    message.metadata_ = metadata
    await db.flush()

    assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("reasoning-worker")
    assert round_ is not None

    turn = await build_turn(round_.id, lease_token=round_.lease_token)

    assert turn.direct_work_requested is True
    assert turn.reasoning_effort_override == expected_effort


@pytest.mark.asyncio
@pytest.mark.parametrize("latest_uri", [None, "document://12345678-1234-4234-8234-123456789abc", "https://example.invalid/injected"])
@pytest.mark.parametrize("focus", [None, {
    "revision": 7, "surface": "rendered",
    "selection": {"start": 20, "end": 27, "text": "passage", "truncated": False},
    "cursor": {"offset": 27, "before": "Chosen passage", "after": " to revise"},
    "viewport": {"start": 0, "end": 37, "text": "Chosen passage to revise", "truncated": False},
}, {"revision": 4, "surface": "format", "document_format": "sample.drawing",
    "anchor": {"kind": "point", "x": 14, "y": 24}},
    {"revision": 2, "surface": "history", "document_format": "sample.drawing"},
    {"revision": -1, "surface": "invalid"}])
async def test_build_turn_includes_only_the_latest_chat_document_in_the_prompt(
    db: AsyncSession, latest_uri: str | None, focus: dict[str, object] | None,
) -> None:
    agent, connection, room = await _scope(db)
    old = await _message(db, connection, room, 1, "Premier message")
    old.platform = "internal"
    old.metadata_ = {"displayed_document_uri": f"document://{uuid4()}"}
    old.metadata_["document_focus"] = {"revision": 1, "surface": "rendered", "cursor": {"offset": 0, "before": "obsolete passage", "after": ""}}
    latest = await _message(db, connection, room, 2, "Continue ici")
    latest.platform = "internal"
    latest.metadata_ = {"displayed_document_uri": latest_uri} if latest_uri else {}
    latest.metadata_["document_focus"] = focus
    await db.flush()
    for message in [old, latest]:
        assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("visible-document-worker")
    assert round_ is not None
    turn = await build_turn(round_.id, lease_token=round_.lease_token)
    expected = latest_uri is not None and latest_uri.startswith("document://")
    assert "Chat display context" not in turn.source_request
    assert "Premier message" in turn.source_request and "Continue ici" in turn.source_request
    assert ("Chat display context" in turn.objective) is expected
    assert ("Chat display context" in str(turn.messages[-1]["text"])) is expected
    if expected:
        assert latest_uri in turn.objective
    assert old.metadata_["displayed_document_uri"] not in turn.objective
    assert "obsolete passage" not in turn.objective
    assert "Document attention snapshot" not in turn.source_request
    valid_focus = focus is not None and focus["surface"] != "invalid"
    assert ("Document attention snapshot" in turn.objective) is (expected and valid_focus)
    assert ("Chat display context" in turn.display_context) is expected
    assert ("Document attention snapshot" in turn.display_context) is (expected and valid_focus)
    if expected and focus is not None and focus["surface"] == "rendered":
        assert '"offset":27' in turn.objective
        assert '"text":"passage"' in turn.objective
        assert "Chosen passage to revise" in str(turn.messages[-1]["text"])
    if expected and focus is not None and focus["surface"] == "format":
        assert '"anchor":{"kind":"point","x":14,"y":24}' in turn.objective
    if expected and focus is not None and focus["surface"] == "history":
        assert '"revision":2,"surface":"history"' in turn.objective
    assert latest.text == "Continue ici"
    assert old.text == "Premier message"


@pytest.mark.asyncio
@pytest.mark.parametrize("platform, include_snapshot, admitted_editor", [
    ("internal", True, True), ("internal", True, False),
    ("internal", False, True), ("telegram", True, True),
])
async def test_build_turn_uses_only_the_current_internal_process_editor_snapshot(
    db: AsyncSession, platform: str, include_snapshot: bool, admitted_editor: bool,
) -> None:
    from app.messenger.contracts import EDITOR_TOOL_SURFACE_KEY, PROCESS_EDITOR_CONTEXT_KEY, ProcessEditorContext
    from core.user import UserModel

    agent, connection, room = await _scope(db)
    requester = UserModel(email=f"process-editor-{uuid4()}@example.test", hashed_password="unused", is_active=True)
    db.add(requester)
    await db.flush()
    snapshot = ProcessEditorContext(
        title="Synthetic draft", description="", scope_path=["subprocess"],
        selected_node_id="review", selected_node_title="Review request", selected_node_kind="human_task",
        diagram='{"nodes":[{"id":"review","title":"Review request"}]}', diagram_format="graph",
    )
    old = await _message(db, connection, room, 1, "Analyze the draft")
    old.platform = "internal"
    old.requester_user_id = requester.id
    old.metadata_ = {PROCESS_EDITOR_CONTEXT_KEY: {
        **snapshot.model_dump(mode="json"), "selected_node_id": "previous-node",
    }}
    old.metadata_[EDITOR_TOOL_SURFACE_KEY] = "process"
    latest = await _message(db, connection, room, 2, "Complete this step")
    latest.platform = platform
    latest.requester_user_id = requester.id
    latest.metadata_ = {PROCESS_EDITOR_CONTEXT_KEY: snapshot.model_dump(mode="json")} if include_snapshot else {}
    if admitted_editor:
        latest.metadata_[EDITOR_TOOL_SURFACE_KEY] = "process"
    await db.flush()
    for message in (old, latest):
        assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("process-editor-worker")
    assert round_ is not None
    turn = await build_turn(round_.id, lease_token=round_.lease_token)
    expected = platform == "internal" and include_snapshot
    assert ("Process editor snapshot" in turn.display_context) is expected
    assert turn.editor_tool_surface == ("process" if expected and admitted_editor else None)
    assert ('"selected_node_id":"review"' in turn.objective) is expected
    assert ('"scope_path":["subprocess"]' in str(turn.messages[-1]["text"])) is expected
    assert "previous-node" not in turn.objective
    assert "Review request" not in turn.source_request
    assert latest.text == "Complete this step"


@pytest.mark.asyncio
@pytest.mark.parametrize("current,editable", [(True, True), (True, False), (False, True)])
async def test_task_editor_context_is_bound_to_the_newest_message(db: AsyncSession, current: bool, editable: bool) -> None:
    from app.messenger.contracts import EDITOR_TOOL_SURFACE_KEY
    from core.user import UserModel

    agent, connection, room = await _scope(db)
    requester = UserModel(email=f"editor-{uuid4()}@example.test", hashed_password="unused", is_active=True)
    db.add(requester)
    await db.flush()
    for index in (1, 2):
        message = await _message(db, connection, room, index, "Review the task")
        message.platform = "internal"
        message.requester_user_id = requester.id
        message.metadata_ = {"project_task_id": 41} if index == 1 or current else {}
        if editable and message.metadata_:
            message.metadata_[EDITOR_TOOL_SURFACE_KEY] = "project"
        await db.flush()
        assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("task-editor-worker")
    assert round_ is not None
    turn = await build_turn(round_.id, lease_token=round_.lease_token)
    assert turn.project_task_id == (41 if current else None)
    assert ("galaris://project_task/41" in turn.display_context) is current
    assert turn.editor_tool_surface == ("project" if current and editable else None)


@pytest.mark.asyncio
async def test_build_turn_treats_plan_directive_as_a_direct_work(
    db: AsyncSession,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "@plan Analyse le rapport")
    await db.flush()

    assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("plan-worker")
    assert round_ is not None

    turn = await build_turn(round_.id, lease_token=round_.lease_token)

    assert turn.direct_work_requested is True


@pytest.mark.asyncio
async def test_build_turn_projects_a_pending_choice_for_the_exact_sender(
    db: AsyncSession,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(
        db,
        connection,
        room,
        1,
        "Ne lance pas cette commande, corrige plutôt le rapport.",
    )
    interaction = Interaction(
        reference="DEC1DE42",
        kind="hermes_approval",
        agent_id=agent.id,
        connection_id=connection.id,
        service_id=connection.service_id,
        room_id=str(room.id),
        user_id="human-42",
        title="Approbation requise",
        body="Commande: rm rapport.tmp",
        options=[
            {"id": "once", "label": "Approuver une fois"},
            {"id": "deny", "label": "Refuser"},
        ],
        metadata_={"work_id": str(uuid4())},
        expires_at=datetime.now(timezone.utc) + timedelta(minutes=5),
    )
    db.add(interaction)
    await db.flush()

    assert await admit_message(
        message,
        agent_id=agent.id,
        connection_id=connection.id,
        language="fr",
    )
    round_ = await claim_next_round("pending-choice-worker")
    assert round_ is not None

    turn = await build_turn(round_.id, lease_token=round_.lease_token)

    assert turn.messaging_context["service_id"] == connection.service_id
    assert turn.pending_interactions == (
        {
            "reference": "DEC1DE42",
            "kind": "hermes_approval",
            "title": "Approbation requise",
            "body": "Commande: rm rapport.tmp",
            "options": (
                {"id": "once", "label": "Approuver une fois"},
                {"id": "deny", "label": "Refuser"},
            ),
            "work_id": interaction.metadata_["work_id"],
            "expires_at": interaction.expires_at.isoformat(),
        },
    )


@pytest.mark.asyncio
async def test_admission_copies_exact_contact_before_topic_classification(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from app.memory import MessengerContactObservation, observe_messenger_contact

    agent, connection, room = await _scope(db)
    contact_id = await observe_messenger_contact(
        MessengerContactObservation(
            owner_agent_id=agent.id,
            messaging_id="telegram",
            user_id="human-42",
            display_name="Nicolas",
        )
    )
    message = await _message(db, connection, room, 1, "nouveau sujet")
    message.contact_memory_item_id = contact_id
    await db.flush()

    assert await admit_message(
        message, agent_id=agent.id, connection_id=connection.id
    )
    round_ = await db.scalar(
        select(ConversationRound).where(ConversationRound.room_id == room.id)
    )

    assert round_ is not None
    assert round_.topic_id is None
    assert round_.contact_memory_item_id == contact_id

    sent: list[tuple[UUID | str, str]] = []
    _install_messenger(monkeypatch, db, connection, room, sent)
    claimed = await claim_next_round("contact-output-worker")
    assert claimed is not None and claimed.id == round_.id
    turn = await build_turn(claimed.id, lease_token=claimed.lease_token)
    assert turn.messages[-1]["sender_contact_id"] == str(contact_id)
    assert turn.messages[-1]["sender_contact_label"] == "Nicolas"
    assert f"contact:{contact_id}" in turn.source_request
    assert await complete_round(
        claimed.id,
        ConversationOutcome(text="réponse liée au contact"),
        lease_token=claimed.lease_token,
    ) == "SUCCEEDED"
    output_message = await db.scalar(
        select(Message)
        .join(
            ConversationRoundMessage,
            ConversationRoundMessage.message_id == Message.id,
        )
        .where(
            ConversationRoundMessage.round_id == round_.id,
            ConversationRoundMessage.role == "output",
        )
    )
    assert output_message is not None
    assert output_message.contact_memory_item_id == contact_id


@pytest.mark.asyncio
async def test_linked_work_uses_creation_time_for_a_never_updated_work(
    db: AsyncSession,
) -> None:
    agent, _connection, room = await _scope(db)
    historical_round = ConversationRound(
        room_id=room.id,
        language="fr",
        status="SUCCEEDED",
        finished_at=datetime.now(timezone.utc),
    )
    work = Work(
        label="Travail historique",
        objective="Conserver un travail qui n'a jamais été modifiée.",
        status=WorkStatus.SUCCESS,
        agent_id=agent.id,
    )
    db.add_all([historical_round, work])
    await db.flush()
    assert work.updated_at is None
    db.add(
        ConversationWorkLink(
            round_id=historical_round.id,
            work_id=work.id,
            action_key=f"work-{uuid4()}",
        )
    )
    await db.flush()

    snapshots = await conversation_service.linked_work_snapshot(room.id)

    assert len(snapshots) == 1
    assert snapshots[0]["work_id"] == str(work.id)
    assert snapshots[0]["created_at"] == work.created_at.astimezone().isoformat(
        timespec="minutes"
    )
    assert snapshots[0]["state_since"] == work.created_at.astimezone().isoformat(
        timespec="minutes"
    )
    assert snapshots[0]["updated_at"] == work.created_at.isoformat()


@pytest.mark.asyncio
async def test_linked_work_includes_voice_work_bound_to_the_canonical_room(
    db: AsyncSession,
) -> None:
    agent, _connection, room = await _scope(db)
    work = Work(
        label="Travail audio",
        objective="<p>Travail admis pendant l'appel.</p>",
        status=WorkStatus.CREATE,
        agent_id=agent.id,
        message_group_id=str(room.id),
        message_platform="voice:nextcloud_talk",
    )
    db.add(work)
    await db.flush()

    snapshots = await conversation_service.linked_work_snapshot(room.id)

    assert [snapshot["work_id"] for snapshot in snapshots] == [str(work.id)]
    assert snapshots[0]["objective"] == "<p>Travail admis pendant l'appel.</p>"


@pytest.mark.asyncio
async def test_linked_work_filters_and_orders_work_items_by_operational_recency(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    now = datetime(2026, 8, 24, 12, 0, tzinfo=timezone.utc)
    monkeypatch.setattr(conversation_service, "_now", lambda: now)
    agent, _connection, room = await _scope(db)
    historical_round = ConversationRound(
        room_id=room.id,
        language="fr",
        status="SUCCEEDED",
        finished_at=now,
    )
    db.add(historical_round)
    await db.flush()

    work_items = [
        Work(
            label="Running",
            objective="R" * 400,
            status=WorkStatus.EXEC,
            agent_id=agent.id,
            lease_token=uuid4(),
            created_at=now - timedelta(days=4),
            updated_at=now - timedelta(days=3),
        ),
        Work(
            label="Waiting old",
            status=WorkStatus.DISPATCH,
            paused=True,
            data={"pause_reasons": ["await"]},
            agent_id=agent.id,
            created_at=now - timedelta(days=4),
            updated_at=now - timedelta(days=3),
        ),
        Work(
            label="Queued",
            status=WorkStatus.CREATE,
            agent_id=agent.id,
            created_at=now - timedelta(days=5),
        ),
        Work(
            label="Paused recent",
            status=WorkStatus.DISPATCH,
            paused=True,
            data={"pause_reasons": ["user"]},
            agent_id=agent.id,
            created_at=now - timedelta(days=2),
            updated_at=now - timedelta(hours=24),
        ),
        Work(
            label="Paused stale",
            status=WorkStatus.DISPATCH,
            paused=True,
            data={"pause_reasons": ["user"]},
            agent_id=agent.id,
            created_at=now - timedelta(days=2),
            updated_at=now - timedelta(hours=25),
        ),
        Work(
            label="Terminal newest",
            status=WorkStatus.SUCCESS,
            agent_id=agent.id,
            created_at=now - timedelta(days=1),
            updated_at=now - timedelta(minutes=10),
        ),
        Work(
            label="Terminal second",
            status=WorkStatus.ERROR,
            agent_id=agent.id,
            created_at=now - timedelta(days=1),
            updated_at=now - timedelta(minutes=20),
        ),
        Work(
            label="Terminal third",
            status=WorkStatus.SUCCESS,
            agent_id=agent.id,
            created_at=now - timedelta(days=1),
            updated_at=now - timedelta(minutes=30),
            data={"working_set": {"resources": "unread historical checkpoint"}},
        ),
        Work(
            label="Terminal stale",
            status=WorkStatus.ERROR,
            agent_id=agent.id,
            created_at=now - timedelta(days=1),
            updated_at=now - timedelta(minutes=60),
            data={"working_set": {"resources": "unread historical checkpoint"}},
        ),
    ]
    db.add_all(work_items)
    await db.flush()
    for work in work_items:
        db.add(
            ConversationWorkLink(
                round_id=historical_round.id,
                work_id=work.id,
                action_key=f"work-{work.id}",
            )
        )
    await db.flush()

    snapshots = await conversation_service.linked_work_snapshot(room.id)

    assert [snapshot["label"] for snapshot in snapshots] == [
        "Running",
        "Waiting old",
        "Queued",
        "Paused recent",
        "Terminal newest",
        "Terminal second",
    ]
    assert len(str(snapshots[0]["objective"])) == 250
    assert datetime.fromisoformat(str(snapshots[0]["created_at"])) == datetime(
        2026, 8, 20, 12, tzinfo=timezone.utc
    )
    assert datetime.fromisoformat(str(snapshots[0]["state_since"])) == datetime(
        2026, 8, 21, 12, tzinfo=timezone.utc
    )


@pytest.mark.asyncio
@pytest.mark.parametrize("old_missions", [0, 100, 1000])
async def test_linked_work_keeps_every_non_terminal_work_beyond_legacy_limit(
    db: AsyncSession, old_missions: int,
) -> None:
    from tests.sql_reads import measured_reads
    agent, _connection, room = await _scope(db)
    historical_round = ConversationRound(
        room_id=room.id,
        language="fr",
        status="SUCCEEDED",
        finished_at=datetime.now(timezone.utc),
    )
    work_items = [
        Work(
            label=f"Queued {index}",
            status=WorkStatus.CREATE,
            agent_id=agent.id,
        )
        for index in range(12)
    ]
    past = datetime.now(timezone.utc) - timedelta(days=7)
    history = [Work(label="Old mission", status=WorkStatus.SUCCESS, agent_id=agent.id,
                    created_at=past, updated_at=past) for _ in range(old_missions)]
    db.add_all([historical_round, *work_items, *history])
    await db.flush()
    db.add_all(
        [
            ConversationWorkLink(
                round_id=historical_round.id,
                work_id=work.id,
                action_key=f"work-{work.id}",
            )
            for work in [*work_items, *history]
        ]
    )
    await db.flush()

    async with measured_reads(db, f"linked work {old_missions} old missions") as reads:
        snapshots = await conversation_service.linked_work_snapshot(room.id)

    assert len(snapshots) == 12
    assert {snapshot["work_id"] for snapshot in snapshots} == {
        str(work.id) for work in work_items
    }
    assert len(reads) <= 3


@pytest.mark.asyncio
async def test_room_work_projection_keeps_the_full_cross_agent_hierarchy(
    db: AsyncSession,
) -> None:
    agent, _connection, room = await _scope(db)
    other_agent = Agent(
        title_id=agent.title_id,
        first_name="Delegated",
        last_name="Agent",
        code=f"delegated-{uuid4().hex[:10]}",
        agent_driver="hermes",
    )
    db.add(other_agent)
    await db.flush()
    round_ = ConversationRound(room_id=room.id, language="fr", status="SUCCEEDED")
    stale_topic = Topic(title=f"Stale work topic {uuid4().hex[:8]}")
    db.add(stale_topic)
    await db.flush()
    root = Work(
        label="Conversation root",
        status=WorkStatus.EXEC,
        agent_id=agent.id,
        topic_id=stale_topic.id,
    )
    unrelated_parent = Work(label="Outside parent", status=WorkStatus.SUCCESS, agent_id=agent.id)
    unrelated = Work(label="Unrelated", status=WorkStatus.EXEC, agent_id=agent.id)
    db.add_all([round_, root, unrelated_parent, unrelated])
    await db.flush()
    delegated = Work(
        label="Delegated work",
        status=WorkStatus.EXEC,
        agent_id=other_agent.id,
        parent_id=root.id,
        source_work_id=root.id,
    )
    db.add(delegated)
    await db.flush()
    causal_only = Work(
        label="Causal continuation",
        status=WorkStatus.EXEC,
        agent_id=other_agent.id,
        parent_id=unrelated_parent.id,
        source_work_id=delegated.id,
    )
    db.add(causal_only)
    await db.flush()
    grandchild = Work(
        label="Grandchild",
        status=WorkStatus.CREATE,
        agent_id=agent.id,
        parent_id=causal_only.id,
    )
    db.add(grandchild)
    await db.flush()
    db.add(
        ConversationWorkLink(
            round_id=round_.id,
            work_id=root.id,
            action_key="root-work",
        )
    )
    await db.flush()

    first_page = await work_link_projection.list_room_work_items(room.id, page=1, page_size=2)
    second_page = await work_link_projection.list_room_work_items(room.id, page=2, page_size=2)
    third_page = await work_link_projection.list_room_work_items(room.id, page=3, page_size=2)

    by_id = {item.id: item for item in [*first_page.items, *second_page.items, *third_page.items]}
    assert set(by_id) == {root.id, delegated.id, causal_only.id, grandchild.id, unrelated.id}
    assert first_page.total == second_page.total == third_page.total == 5
    assert by_id[unrelated.id].directly_linked is False
    assert first_page.page == 1
    assert second_page.page == 2
    assert first_page.page_size == second_page.page_size == 2
    assert by_id[root.id].tree_parent_id is None
    assert by_id[root.id].directly_linked is True
    assert by_id[root.id].topic_id is None
    assert by_id[delegated.id].tree_parent_id == root.id
    assert by_id[delegated.id].agent_id == other_agent.id
    assert by_id[causal_only.id].tree_parent_id == delegated.id
    assert by_id[grandchild.id].tree_parent_id == causal_only.id


@pytest.mark.asyncio
@pytest.mark.parametrize("with_message", [False, True])
async def test_room_work_items_include_agent_work_outside_the_message_window(
    db: AsyncSession, with_message: bool,
) -> None:
    agent, connection, room = await _scope(db)
    other_agent, _other_connection, other_room = await _scope(db)
    message = await _message(db, connection, room, 1, "Current exchange") if with_message else None
    ongoing = [
        Work(label=f"Ongoing {status.value}", agent_id=agent.id, status=status)
        for status in (WorkStatus.CREATE, WorkStatus.DISPATCH, WorkStatus.PLAN, WorkStatus.EXEC)
    ]
    waiting = Work(
        label="Waiting for a reply", agent_id=agent.id, status=WorkStatus.EXEC,
        paused=True, data={"pause_reasons": ["await"], "awaiting_reply": {"kind": "goal_referrer"}},
    )
    excluded = [
        Work(label="Completed elsewhere", agent_id=agent.id, status=WorkStatus.SUCCESS),
        Work(label="Failed elsewhere", agent_id=agent.id, status=WorkStatus.ERROR),
        Work(label="Manually paused", agent_id=agent.id, status=WorkStatus.EXEC,
             paused=True, data={"pause_reasons": ["user"]}),
        Work(label="Paused by an agent", agent_id=agent.id, status=WorkStatus.EXEC,
             paused=True, data={"pause_reasons": [f"agent:{agent.id}:{uuid4()}"]}),
        Work(label="Deleted work", agent_id=agent.id, status=WorkStatus.EXEC,
             deleted_at=datetime.now(timezone.utc)),
    ]
    foreign = Work(label="Other agent work", agent_id=other_agent.id, status=WorkStatus.EXEC)
    db.add_all([*ongoing, waiting, *excluded, foreign])
    await db.flush()
    anchor = message.id if message else None

    tree = await work_link_projection.list_room_work_items(room.id, anchor)
    assert {item.id for item in tree.items} == {work.id for work in [*ongoing, waiting]}
    assert tree.total == len(ongoing) + 1
    assert all(not item.directly_linked for item in tree.items)
    other_tree = await work_link_projection.list_room_work_items(other_room.id)
    assert [item.id for item in other_tree.items] == [foreign.id]

    ongoing[-1].status = WorkStatus.SUCCESS
    waiting.status = WorkStatus.SUCCESS
    await db.flush()
    refreshed = await work_link_projection.list_room_work_items(room.id, anchor)
    assert {item.id for item in refreshed.items} == {work.id for work in ongoing[:-1]}


@pytest.mark.asyncio
async def test_room_work_projection_starts_at_oldest_displayed_message(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    agent, connection, room = await _scope(db)
    old_message = await _message(db, connection, room, 1, "Ancien échange")
    visible_document_id = uuid4()
    second_visible_document_id = uuid4()
    deleted_document_id = uuid4()
    visible_message = await _message(
        db,
        connection,
        room,
        2,
        (
            f"Documents courants document://{visible_document_id} "
            f"document://{second_visible_document_id} document://{deleted_document_id}"
        ),
    )
    old_round = ConversationRound(room_id=room.id, language="fr", status="SUCCEEDED")
    visible_round = ConversationRound(room_id=room.id, language="fr", status="SUCCEEDED")
    db.add_all([old_round, visible_round])
    await db.flush()
    db.add_all(
        [
            ConversationRoundMessage(
                round_id=old_round.id,
                message_id=old_message.id,
                role="input",
                sequence=1,
            ),
            ConversationRoundMessage(
                round_id=visible_round.id,
                message_id=visible_message.id,
                role="input",
                sequence=1,
            ),
        ]
    )
    old_document_id = uuid4()
    old_work = Work(
        label="Old work",
        status=WorkStatus.SUCCESS,
        agent_id=agent.id,
        data={
            "working_set": WorkingSet(
                resources=[
                    WorkingResource(
                        resource_type="memory_document",
                        role="draft",
                        reference=f"document://{old_document_id}",
                        label="Old document",
                    )
                ]
            ).model_dump(mode="json")
        },
    )
    visible_work = Work(
        label="Visible work",
        status=WorkStatus.SUCCESS,
        agent_id=agent.id,
        data={
            "working_set": WorkingSet(
                resources=[
                    WorkingResource(
                        resource_type="memory_document",
                        role="draft",
                        reference=f"document://{visible_document_id}",
                        label="Visible document",
                    )
                ]
            ).model_dump(mode="json")
        },
    )
    db.add_all([old_work, visible_work])
    await db.flush()
    db.add_all(
        [
            ConversationWorkLink(
                round_id=old_round.id,
                work_id=old_work.id,
                action_key="old-work",
            ),
            ConversationWorkLink(
                round_id=visible_round.id,
                work_id=visible_work.id,
                action_key="visible-work",
            ),
        ]
    )
    definition = ProcessDefinition(
        agent_id=agent.id,
        service_id=connection.service_id,
        engine_process_id=f"workflow-{uuid4()}",
        label="Conversation process",
    )
    db.add(definition)
    await db.flush()
    old_run = ProcessRun(
        process_id=definition.id,
        launcher_agent_id=agent.id,
        work_id=old_work.id,
        engine_code="fake",
        correlation_id=f"old-{uuid4()}",
        callback_token=uuid4().hex,
        status="success",
        input={},
    )
    visible_run = ProcessRun(
        process_id=definition.id,
        launcher_agent_id=agent.id,
        work_id=visible_work.id,
        engine_code="fake",
        correlation_id=f"visible-{uuid4()}",
        callback_token=uuid4().hex,
        status="running",
        input={},
    )
    visible_direct_run = ProcessRun(
        process_id=definition.id,
        launcher_agent_id=agent.id,
        engine_code="fake",
        correlation_id=f"visible-direct-{uuid4()}",
        callback_token=uuid4().hex,
        status="queued",
        input={},
    )
    db.add_all([old_run, visible_run, visible_direct_run])
    await db.flush()
    db.add(
        ConversationProcessLink(
            round_id=visible_round.id,
            process_run_id=visible_direct_run.id,
            action_key="visible-process",
        )
    )
    await db.flush()

    canonical_updated_at = datetime.now(timezone.utc)
    metadata_resolver = AsyncMock(
        return_value={
            visible_document_id: ConversationDocumentMetadata(
                id=visible_document_id,
                title="Canonical visible document title",
                revision=7,
                updated_at=canonical_updated_at,
            ),
            deleted_document_id: ConversationDocumentMetadata(
                id=deleted_document_id,
                title="Synthetic deleted working document",
                revision=3,
                updated_at=canonical_updated_at,
                deleted=True,
            ),
        }
    )
    monkeypatch.setattr(
        work_projection,
        "resolve_conversation_document_metadata",
        metadata_resolver,
    )
    monkeypatch.setattr(
        work_projection,
        "resolve_conversation_room_documents",
        AsyncMock(return_value=()),
    )

    work_items = await work_link_projection.list_room_work_items(room.id, visible_message.id)
    first_document_page = await work_projection.list_room_documents(
        room.id, visible_message.id, agent_id=agent.id, page=1, page_size=1
    )
    second_document_page = await work_projection.list_room_documents(
        room.id, visible_message.id, agent_id=agent.id, page=2, page_size=1
    )
    first_process_page = await work_projection.list_room_processes(
        room.id, visible_message.id, page=1, page_size=1
    )
    second_process_page = await work_projection.list_room_processes(
        room.id, visible_message.id, page=2, page_size=1
    )

    assert [item.id for item in work_items.items] == [visible_work.id]
    documents = [*first_document_page.items, *second_document_page.items]
    assert first_document_page.total == second_document_page.total == 2
    assert {item.id for item in documents} == {
        visible_document_id,
        second_visible_document_id,
    }
    visible_document = next(
        item for item in documents if item.id == visible_document_id
    )
    assert visible_document.label == "Canonical visible document title"
    assert visible_document.revision == 7
    assert visible_document.updated_at == canonical_updated_at
    metadata_resolver.assert_awaited()
    processes = [*first_process_page.items, *second_process_page.items]
    assert first_process_page.total == second_process_page.total == 2
    assert {item.id for item in processes} == {
        visible_run.id,
        visible_direct_run.id,
    }


@pytest.mark.asyncio
async def test_room_never_claims_two_rounds_concurrently(committed_database) -> None:
    from core.user import UserModel

    async def claim(worker: str) -> ConversationRound | None:
        async with get_db_session():
            return await claim_next_round(worker)

    async with get_db_session() as db:
        user = UserModel(email=f"claim-{uuid4()}@example.test", hashed_password="unused")
        db.add(user)
        await db.flush()
        agent, connection, room = await _scope(db, user_id=user.id)
        first = await _message(db, connection, room, 1, "version A")
        assert await admit_message(first, agent_id=agent.id, connection_id=connection.id)

    claims = await asyncio.gather(*(claim(f"worker-{index}") for index in range(4)))
    running_claims = [round_ for round_ in claims if round_ is not None]
    assert len(running_claims) == 1
    running = running_claims[0]

    async with get_db_session() as db:
        second = await _message(db, connection, room, 2, "correction B")
        assert await admit_message(second, agent_id=agent.id, connection_id=connection.id)
    assert all(round_ is None for round_ in await asyncio.gather(
        *(claim(f"busy-worker-{index}") for index in range(4))
    ))
    async with get_db_session():
        assert not await mark_effect_if_fresh(running.id, lease_token=running.lease_token)
        assert await complete_round(
            running.id, ConversationOutcome(text="réponse obsolète"),
            lease_token=running.lease_token,
        ) == "SUPERSEDED"

    claims = await asyncio.gather(*(claim(f"successor-{index}") for index in range(4)))
    successors = [round_ for round_ in claims if round_ is not None]
    assert len(successors) == 1
    async with get_db_session() as db:
        linked_ids = list(
            await db.scalars(
                select(ConversationRoundMessage.message_id)
                .where(
                    ConversationRoundMessage.round_id == successors[0].id,
                    ConversationRoundMessage.role == "input",
                )
                .order_by(ConversationRoundMessage.sequence)
            )
        )
    assert linked_ids == [first.id, second.id]


@pytest.mark.asyncio
@pytest.mark.parametrize("effect_started", [False, True])
async def test_text_turn_detects_new_input_without_replaying_effects(
    db: AsyncSession, effect_started: bool,
) -> None:
    agent, connection, room = await _scope(db)
    first = await _message(db, connection, room, 1, "version A")
    await admit_message(first, agent_id=agent.id, connection_id=connection.id)
    running = await claim_next_round("interrupt-worker")
    assert running is not None
    turn = await build_turn(running.id, lease_token=running.lease_token)
    assert turn.should_interrupt is not None
    assert not await turn.should_interrupt()
    await db.refresh(running)
    assert not running.effect_started
    if effect_started:
        assert await turn.assert_fresh_before_effect()

    second = await _message(db, connection, room, 2, "correction B")
    await admit_message(second, agent_id=agent.id, connection_id=connection.id)
    assert not await admit_message(second, agent_id=agent.id, connection_id=connection.id)
    third = await _message(db, connection, room, 3, "et précision C")
    await admit_message(third, agent_id=agent.id, connection_id=connection.id)
    assert await turn.should_interrupt()
    assert not await conversation_service.newer_input_pending(running.id, lease_token=uuid4())
    assert await claim_next_round("other-worker") is None
    status = await complete_round(
        running.id, ConversationOutcome(
            text="", metadata={"interrupted": True},
            execution_result=AIResult(prompt="version A", messages=[
                AIMessage(type="text", content="Ancien brouillon"),
                AIMessage(type="tool", tool_name="test_effect", content="receipt"),
            ]),
        ), lease_token=running.lease_token,
    )
    assert status == ("STALE_AFTER_EFFECT" if effect_started else "SUPERSEDED")
    await db.refresh(running)
    assert running.execution_result["messages"][-1]["content"] == "receipt"
    assert not await db.scalar(select(ConversationRoundMessage.message_id).where(
        ConversationRoundMessage.round_id == running.id,
        ConversationRoundMessage.role == "output",
    ))
    assert not await turn.should_interrupt()
    successor = await claim_next_round("other-worker")
    assert successor is not None
    next_turn = await build_turn(successor.id, lease_token=successor.lease_token)
    assert ("version A" in next_turn.objective) is (not effect_started)
    assert "correction B" in next_turn.objective
    assert "précision C" in next_turn.objective


@pytest.mark.asyncio
@pytest.mark.parametrize("effect_started", [False, True])
async def test_interrupted_draft_is_never_delivered_without_a_successor(
    db: AsyncSession, effect_started: bool,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "première demande")
    await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("interrupted-worker")
    turn = await build_turn(round_.id, lease_token=round_.lease_token)
    if effect_started:
        assert await turn.assert_fresh_before_effect()
    status = await complete_round(round_.id, ConversationOutcome(
        text="", metadata={"interrupted": True},
        execution_result=AIResult(prompt="", messages=[AIMessage(type="text", content="Brouillon")]),
    ), lease_token=round_.lease_token)
    assert status == ("STALE_AFTER_EFFECT" if effect_started else "INTERRUPTED")
    await db.refresh(round_)
    assert round_.status == ("SUCCEEDED" if effect_started else "FROZEN")
    links = list(await db.scalars(select(ConversationRoundMessage).where(
        ConversationRoundMessage.round_id == round_.id,
    )))
    assert len(links) == 1 and links[0].role == "input"
    assert (links[0].consumed_at is not None) is effect_started


@pytest.mark.asyncio
@pytest.mark.parametrize("phase", ["dispatcher", "objective", "attachment", "history"])
@pytest.mark.parametrize("cause", ["new_input", "shutdown"])
async def test_preparation_interruption_preserves_inputs_and_starts_successor(committed_database, monkeypatch, phase, cause):
    from core.database import get_db_session
    from core.user.models import User
    from app.conversation import controller, scheduler, facade, mcp
    from app.harness import conversation as harness

    entered = asyncio.Event()
    stopped = asyncio.Event()
    release = asyncio.Event()
    async def blocked(*args, **kwargs):
        entered.set()
        try:
            await asyncio.Event().wait()
        finally:
            stopped.set()
    monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
    monkeypatch.setattr(facade, "publish_round_activity", AsyncMock())
    monkeypatch.setattr(facade, "publish_runtime_event", AsyncMock())
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    monkeypatch.setattr(scheduler, "_scheduler_work", None)
    monkeypatch.setattr(scheduler, "_running", {})
    monkeypatch.setattr(harness, "build_conversation_session", AsyncMock(return_value=SimpleNamespace(messages=[])))
    resend = AsyncMock()
    monkeypatch.setattr("app.file_share.resource_copy", resend)
    if phase == "attachment":
        async def attachment_history(*args, **kwargs):
            entered.set()
            try:
                await release.wait()
            finally:
                stopped.set()
            return SimpleNamespace(messages=[{"attachments": [{
                "local_id": str(uuid4()), "name": "rapport.pdf",
            }]}])
        monkeypatch.setattr(harness, "build_conversation_session", attachment_history)
    elif phase == "history":
        monkeypatch.setattr(harness, "build_conversation_session", blocked)
    elif phase == "objective":
        monkeypatch.setattr(mcp, "generate_work_fields", blocked)
    else:
        monkeypatch.setattr(harness, "dispatch_conversation", blocked)
    initial = "@work Prépare le rapport" if phase == "objective" else "Prépare le rapport"
    if phase == "attachment":
        initial = "Renvoie le fichier rapport.pdf déjà créé."
    async with get_db_session() as db:
        user = User(email=f"preparation-{uuid4()}@example.test", hashed_password="unused", is_active=True)
        db.add(user)
        await db.flush()
        agent, connection, room = await _scope(db, user_id=user.id)
        message = await _message(db, connection, room, 1, initial)
        await admit_message(message, agent_id=agent.id, connection_id=connection.id)
        round_ = await claim_next_round("first-worker")
        round_id, lease_token = round_.id, round_.lease_token

    execute = scheduler._execute if cause == "shutdown" else scheduler._execute_action
    work = asyncio.create_task(execute(round_id, lease_token))
    try:
        await asyncio.wait_for(entered.wait(), 3)
        if cause == "shutdown":
            scheduler._running[work] = round_id
            await asyncio.wait_for(scheduler.stop(), 3)
            assert work.cancelled()
        else:
            async with get_db_session() as db:
                correction = await _message(db, connection, room, 2, "Utilise les chiffres corrigés")
                await admit_message(correction, agent_id=agent.id, connection_id=connection.id)
            release.set()
            await asyncio.wait_for(work, 3)
        assert stopped.is_set()
        resend.assert_not_awaited()
        async with get_db_session() as db:
            previous = await db.get(ConversationRound, round_id)
            assert previous.status == ("FROZEN" if cause == "shutdown" else "SUPERSEDED")
            assert previous.effect_started is False
            assert not list(await db.scalars(select(Work).where(Work.agent_id == agent.id)))
            successor = await claim_next_round("next-worker")
            assert successor is not None
            turn = await build_turn(successor.id, lease_token=successor.lease_token)
            assert initial in turn.objective
            assert ("Utilise les chiffres corrigés" in turn.objective) == (cause == "new_input")
            if cause == "shutdown":
                assert successor.id == round_id
                assert successor.lease_token != lease_token
    finally:
        work.cancel()
        await asyncio.gather(work, return_exceptions=True)


@pytest.mark.asyncio
async def test_expired_round_heartbeat_cannot_resurrect_its_owner(db):
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "Prépare le rapport")
    await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("old-worker")
    token = round_.lease_token
    round_.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()
    assert not await renew_round_lease(round_.id, token)
    recovered = await claim_next_round("new-worker")
    assert recovered.id == round_.id and recovered.lease_token != token
    assert not await mark_effect_if_fresh(round_.id, lease_token=token)


@pytest.mark.asyncio
@pytest.mark.parametrize("driver_code", ["internal", "claude_embedded"])
async def test_recovered_round_uses_pydantic_after_harness_retirement(db, driver_code):
    agent, connection, room = await _scope(db)
    agent.agent_driver = driver_code
    inbound = await _message(db, connection, room, 1, "Answer this synthetic message")
    assert await admit_message(inbound, agent_id=agent.id, connection_id=connection.id)
    first_claim = await claim_next_round("first-worker")
    assert first_claim is not None and first_claim.lease_token is not None
    old_lease = first_claim.lease_token
    first_claim.driver_code = driver_code

    agent.agent_driver = "internal" if driver_code == "claude_embedded" else "claude_embedded"
    first_claim.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()
    recovered = await claim_next_round("recovery-worker")
    assert recovered is not None and recovered.lease_token is not None
    assert recovered.id == first_claim.id and recovered.lease_token != old_lease
    turn = await build_turn(recovered.id, lease_token=recovered.lease_token)
    assert turn.driver_code == "internal"


@pytest.mark.asyncio
async def test_expired_retired_round_keeps_its_checkpoint_and_excludes_its_input_from_the_successor(db):
    from app.agent.contracts import AgentRunCheckpoint
    from app.services.facade import canonical_authorization_snapshot
    from core.util import get_encryption_service

    agent, connection, room = await _scope(db)
    first = await _message(db, connection, room, 1, "Historical synthetic instruction")
    assert await admit_message(first, agent_id=agent.id, connection_id=connection.id)
    old = await claim_next_round("old-claude-worker")
    assert old is not None and old.lease_token is not None
    checkpoint = AgentRunCheckpoint(driver_code="claude_embedded", runtime_run_id=str(old.id), status="running",
                                    data={"format": "galaris.claude-effects/v1", "effects": []})
    encrypted = get_encryption_service().encrypt(canonical_authorization_snapshot(checkpoint))
    old.driver_code = "claude_embedded"
    old.encrypted_checkpoint = encrypted
    second = await _message(db, connection, room, 2, "New synthetic instruction")
    assert await admit_message(second, agent_id=agent.id, connection_id=connection.id)
    old.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()

    assert await claim_next_round("retire-expired-worker") is None
    successor = await claim_next_round("new-pydantic-worker")

    assert successor is not None and successor.id != old.id and successor.lease_token is not None
    assert [message_id for message_id in await db.scalars(select(ConversationRoundMessage.message_id).where(
        ConversationRoundMessage.round_id == successor.id, ConversationRoundMessage.role == "input",
    ))] == [second.id]
    await db.refresh(old)
    assert old.status == "ERROR_RESOLVED" and old.driver_code == "claude_embedded"
    assert old.encrypted_checkpoint == encrypted and old.lease_token is None


@pytest.mark.asyncio
async def test_repeated_worker_restarts_do_not_exhaust_conversation_retries(db):
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "Prepare a synthetic report")
    assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("first-worker")
    assert round_ is not None
    for index in range(4):
        old_token = round_.lease_token
        round_.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
        await db.commit()
        recovered = await claim_next_round(f"restarted-worker-{index}")
        assert recovered is not None and recovered.id == round_.id
        assert recovered.lease_token != old_token
        assert not await mark_effect_if_fresh(round_.id, lease_token=old_token)
        round_ = recovered

    # Interruptions do not consume the budget, but real failures still do.
    await fail_round(round_.id, "first provider failure", lease_token=round_.lease_token)
    round_ = await claim_next_round("provider-retry")
    assert round_ is not None
    await fail_round(round_.id, "second provider failure", lease_token=round_.lease_token)
    await db.refresh(round_)
    assert round_.status == "ERROR_RESOLVED"
    assert round_.last_error == "second provider failure"


@pytest.mark.asyncio
@pytest.mark.parametrize("action", ["pause", "stop", "respond"])
@pytest.mark.parametrize("running", [False, True])
async def test_human_control_keeps_inputs_and_suppresses_unfinished_answer(db, action, running, monkeypatch):
    from app.conversation import control_round, list_room_activity
    from app.conversation import preparation

    monkeypatch.setattr(preparation, "_CONTROL_RECONCILE_SECONDS", 30.0)
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "Prepare a synthetic answer")
    await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    if running:
        round_ = await claim_next_round("controlled-worker")
        turn = await build_turn(round_.id, lease_token=round_.lease_token)
    else:
        round_ = await db.scalar(select(ConversationRound).where(ConversationRound.room_id == room.id))
    token = round_.lease_token
    with preparation.watch_room_control(room.id) as wait_for_interrupt:
        command = await control_round(room.id, round_.id, action, expected_attempt=round_.attempt_count)
        async with asyncio.timeout(1):
            await wait_for_interrupt()
    await db.refresh(round_)
    if running:
        assert command.control_action == action
        assert round_.lease_token == token
        assert await turn.should_interrupt()
        assert not await turn.assert_fresh_before_effect()
        assert await claim_next_round("competing-worker") is None
        await complete_round(round_.id, ConversationOutcome(text="Unfinished answer"), lease_token=token)
        await db.refresh(round_)
    expected = {"pause": "PAUSED", "stop": "CANCELLED", "respond": "FROZEN"}[action]
    assert round_.status == expected
    assert round_.lease_token is None
    assert round_.delivery_state == ("SKIPPED" if action == "stop" else "PENDING")
    links = list(await db.scalars(select(ConversationRoundMessage).where(ConversationRoundMessage.round_id == round_.id)))
    assert len(links) == 1 and links[0].role == "input"
    assert (links[0].consumed_at is not None) is (action == "stop")
    page = await list_room_activity(room.id)
    assert page.items[0].status == expected
    assert page.items[0].attempt == (1 if running else 0)
    if action == "pause":
        assert await claim_next_round("after-pause") is None
        await control_round(room.id, round_.id, "resume", expected_attempt=round_.attempt_count)
    elif action == "stop":
        result = await control_round(room.id, round_.id, "restart", expected_attempt=round_.attempt_count)
        repeated = await control_round(room.id, round_.id, "restart", expected_attempt=round_.attempt_count)
        assert repeated.round_id == result.round_id != round_.id
        await db.refresh(round_)
        assert round_.status == "CANCELLED"
    resumed = await claim_next_round("resumed-worker")
    resumed_turn = await build_turn(resumed.id, lease_token=resumed.lease_token)
    assert "synthetic answer" in resumed_turn.objective
    assert resumed_turn.force_response is (action == "respond")


@pytest.mark.asyncio
@pytest.mark.parametrize("action", ["pause", "stop"])
@pytest.mark.parametrize("safe", [False, True])
async def test_human_resume_preserves_receipts_and_refuses_uncertain_effects(db, action, safe):
    from app.agent import AgentRunCheckpoint
    from app.conversation import control_round, ConversationControlConflict
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "Write a synthetic report once")
    await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("effect-worker")
    turn = await build_turn(round_.id, lease_token=round_.lease_token)
    assert await turn.assert_fresh_before_effect()
    checkpoint = AgentRunCheckpoint(driver_code="internal", runtime_run_id=str(round_.id), status="interrupted",
        data={"version": 5, "resume_safe": safe, "effects": [{"tool_name": "synthetic_write",
            "status": "completed" if safe else "started", "effect_policy": "non_idempotent", "result": "receipt"}]})
    await turn.save_checkpoint(checkpoint)
    await control_round(room.id, round_.id, action, expected_attempt=1)
    await complete_round(round_.id, ConversationOutcome(text="", effect_started=True), lease_token=round_.lease_token)
    await db.refresh(round_)
    command = "resume" if action == "pause" else "restart"
    if not safe:
        with pytest.raises(ConversationControlConflict, match="cannot safely resume"):
            await control_round(room.id, round_.id, command, expected_attempt=1)
        assert await claim_next_round("unsafe-replay") is None
    else:
        await control_round(room.id, round_.id, command, expected_attempt=1)
        resumed = await claim_next_round("safe-resume")
        restored = await build_turn(resumed.id, lease_token=resumed.lease_token)
        assert restored.resume_checkpoint.data == checkpoint.data
        assert restored.resume_checkpoint.runtime_run_id == str(resumed.id)
        assert resumed.effect_started


@pytest.mark.asyncio
async def test_control_rejects_wrong_room_old_attempt_and_terminal_response(db):
    from app.conversation import control_round, ConversationControlConflict
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "Synthetic request")
    await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("worker")
    await build_turn(round_.id, lease_token=round_.lease_token)
    with pytest.raises(LookupError):
        await control_round(uuid4(), round_.id, "stop", expected_attempt=1)
    with pytest.raises(ConversationControlConflict, match="another attempt"):
        await control_round(room.id, round_.id, "stop", expected_attempt=0)
    await complete_round(round_.id, ConversationOutcome(text=""), lease_token=round_.lease_token)
    with pytest.raises(ConversationControlConflict, match="no longer available"):
        await control_round(room.id, round_.id, "pause", expected_attempt=1)


@pytest.mark.asyncio
async def test_python_scheduler_leaves_native_text_pause_and_successor_to_rust(db):
    _, native_connection, native_room = await _scope(db)
    held_input = await _message(db, native_connection, native_room, 1, "Native successor input")
    owner = conversation_service.NATIVE_TEXT_LEASE_OWNER
    lease = uuid4()
    draining = ConversationRound(
        id=uuid4(), room_id=native_room.id, status="RUNNING", driver_code="internal",
        lease_owner=owner, lease_token=lease, lease_expires_at=datetime.now(timezone.utc) - timedelta(seconds=1),
        control_action="pause",
    )
    parked = ConversationRound(
        id=uuid4(), room_id=native_room.id, source_round_id=draining.id,
        status="FROZEN", driver_code="internal", lease_owner=owner,
    )
    db.add_all([draining, parked])
    await db.flush()
    db.add(ConversationRoundMessage(round_id=parked.id, message_id=held_input.id, role="input", sequence=1))
    agent, connection, room = await _scope(db)
    ordinary = await _message(db, connection, room, 1, "Python pending input")
    assert await admit_message(ordinary, agent_id=agent.id, connection_id=connection.id)

    claimed = await claim_next_round("python-test-worker")
    assert claimed is not None
    assert claimed.room_id == room.id
    await db.refresh(draining)
    assert draining.lease_token == lease
    assert draining.control_action == "pause"

    draining.status = "PAUSED"
    draining.lease_token = draining.lease_expires_at = None
    await db.flush()
    assert await claim_next_round("python-test-worker") is None
    await db.refresh(parked)
    assert parked.status == "FROZEN"
    assert parked.lease_token is None


@pytest.mark.asyncio
@pytest.mark.parametrize("post_while_pausing", [False, True])
async def test_post_after_pause_automatically_continues_with_both_inputs(db, post_while_pausing):
    from app.conversation import control_round

    agent, connection, room = await _scope(db)
    initial = await _message(db, connection, room, 1, "Prepare a synthetic lesson")
    await admit_message(initial, agent_id=agent.id, connection_id=connection.id)
    previous = await claim_next_round("pause-worker")
    await build_turn(previous.id, lease_token=previous.lease_token)
    token = previous.lease_token
    await control_round(room.id, previous.id, "pause", expected_attempt=1)
    if not post_while_pausing:
        await complete_round(previous.id, ConversationOutcome(text="Unfinished draft"), lease_token=token)
        assert await claim_next_round("held-worker") is None

    incoming = await _message(db, connection, room, 2, "Include a synthetic exercise")
    assert await admit_message(incoming, agent_id=agent.id, connection_id=connection.id)
    assert not await admit_message(incoming, agent_id=agent.id, connection_id=connection.id)
    if post_while_pausing:
        assert await claim_next_round("competing-worker") is None
        await complete_round(previous.id, ConversationOutcome(text="Unfinished draft"), lease_token=token)

    successor = await claim_next_round("automatic-continuation")
    assert successor is not None
    turn = await build_turn(successor.id, lease_token=successor.lease_token)
    assert "Prepare a synthetic lesson" in turn.objective
    assert "Include a synthetic exercise" in turn.objective
    assert not turn.force_response
    await db.refresh(previous)
    assert previous.status == "SUPERSEDED"
    assert previous.resolved_by_round_id == successor.id
    assert previous.lease_token is None
    assert await claim_next_round("duplicate-worker") is None


@pytest.mark.asyncio
async def test_resuming_a_superseded_pause_does_not_interrupt_its_continuation(db):
    from app.conversation import control_round, ConversationControlConflict
    agent, connection, room = await _scope(db)
    first = await _message(db, connection, room, 1, "Original synthetic request")
    await admit_message(first, agent_id=agent.id, connection_id=connection.id)
    paused = await db.scalar(select(ConversationRound).where(ConversationRound.room_id == room.id))
    await control_round(room.id, paused.id, "pause", expected_attempt=0)
    newer = await _message(db, connection, room, 2, "Newer synthetic request")
    await admit_message(newer, agent_id=agent.id, connection_id=connection.id)
    current = await claim_next_round("newer-worker")
    await build_turn(current.id, lease_token=current.lease_token)
    with pytest.raises(ConversationControlConflict, match="no longer available"):
        await control_round(room.id, paused.id, "resume", expected_attempt=0)
    await db.refresh(current)
    assert current.status == "RUNNING" and current.lease_token is not None
    await db.refresh(paused)
    assert paused.status == "SUPERSEDED"


@pytest.mark.asyncio
async def test_reply_only_mode_survives_pause_and_resume(db):
    from app.conversation import control_round
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "Synthetic immediate reply")
    await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await db.scalar(select(ConversationRound).where(ConversationRound.room_id == room.id))
    await control_round(room.id, round_.id, "respond", expected_attempt=0)
    await control_round(room.id, round_.id, "pause", expected_attempt=0)
    await control_round(room.id, round_.id, "resume", expected_attempt=0)
    resumed = await claim_next_round("reply-only-worker")
    turn = await build_turn(resumed.id, lease_token=resumed.lease_token)
    assert turn.force_response


@pytest.mark.asyncio
@pytest.mark.parametrize("state", ["completed", "preparing_work", "unknown", "missing", "corrupt"])
async def test_worker_restart_preserves_receipts_and_refuses_uncertain_mutations(db, state):
    from dataclasses import replace
    from app.agent import AgentRunCheckpoint
    from app.conversation.contracts import ConversationLeaseLostError

    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "Prepare a synthetic report")
    assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("original-worker")
    turn = await build_turn(round_.id, lease_token=round_.lease_token)
    assert turn.save_checkpoint is not None
    effect = {"tool_name": "work_submit" if state == "preparing_work" else "synthetic_write",
              "status": "completed" if state == "completed" else "started",
              "effect_policy": "idempotent" if state == "preparing_work" else "non_idempotent",
              "result": "Durable synthetic receipt"}
    checkpoint = AgentRunCheckpoint(driver_code="internal", runtime_run_id=str(round_.id),
        status="interrupted", data={"version": 5, "resume_safe": state != "unknown", "effects": [effect],
                                    "message_history": [{"synthetic": "x" * 16000}]})
    if state not in {"missing", "corrupt"}:
        # Reusing a driver's mutable list must not change the comparison base
        # after commit. The second entry changes type while preserving equality in Python.
        history = checkpoint.data["message_history"]
        history.append({"synthetic": True})
        await turn.save_checkpoint(replace(checkpoint, data={**checkpoint.data, "effects": []}))
        history[1]["synthetic"] = 1
        await turn.save_checkpoint(checkpoint)
        await db.refresh(round_)
        first, delta = round_.encrypted_checkpoint.split("\n")
        assert len(delta) < len(first) // 4
        from app.conversation.checkpoint_journal import read_checkpoint_payload
        assert type(read_checkpoint_payload(round_.encrypted_checkpoint)["data"]["message_history"][1]["synthetic"]) is int
    await db.refresh(round_)
    if state != "preparing_work":
        assert await turn.assert_fresh_before_effect()
    if state == "corrupt":
        round_.encrypted_checkpoint = "invalid encrypted checkpoint"
    round_.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()
    recovered = await claim_next_round("replacement-worker")
    if state in {"completed", "preparing_work"}:
        assert recovered is not None and recovered.id == round_.id
        resumed_turn = await build_turn(recovered.id, lease_token=recovered.lease_token)
        assert resumed_turn.resume_checkpoint == checkpoint
        with pytest.raises(ConversationLeaseLostError):
            await turn.save_checkpoint(checkpoint)
        await complete_round(recovered.id, ConversationOutcome(text=""), lease_token=recovered.lease_token)
        await db.refresh(recovered)
        assert recovered.status == "SUCCEEDED"
    else:
        assert recovered is None
        await db.refresh(round_)
        assert round_.status == "ERROR_RESOLVED"
        assert "potentially started" not in round_.last_error
        assert round_.encrypted_checkpoint is not None or state == "missing"


@pytest.mark.asyncio
async def test_action_cancellation_on_a_running_worker_keeps_a_bounded_failure_budget(db, monkeypatch):
    from app.conversation import facade, scheduler

    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "Read the synthetic report")
    assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)

    async def disconnect(*_args):
        raise asyncio.CancelledError("synthetic MCP transport closed")

    monkeypatch.setattr(scheduler, "_execute_action", disconnect)
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    monkeypatch.setattr(facade, "publish_round_activity", AsyncMock())
    for expected_status in ("FROZEN", "ERROR_RESOLVED"):
        round_ = await claim_next_round("running-worker")
        with pytest.raises(asyncio.CancelledError):
            await asyncio.create_task(scheduler._execute(round_.id, round_.lease_token))
        await db.refresh(round_)
        assert round_.status == expected_status
    attempts = list(await db.scalars(select(ConversationRoundAttempt).where(
        ConversationRoundAttempt.round_id == round_.id)))
    assert len(attempts) == 2 and all(attempt.status == "ERROR" for attempt in attempts)
    assert await claim_next_round("running-worker") is None


@pytest.mark.asyncio
@pytest.mark.parametrize("phase", ["model", "effect"])
async def test_scheduler_shutdown_releases_the_round_after_checkpoint_cleanup(db, monkeypatch, phase):
    from app.agent import AgentRunCheckpoint
    from app.conversation import controller, facade, scheduler

    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "Read a synthetic report")
    assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("stopping-worker")
    old_token = round_.lease_token
    entered = asyncio.Event()
    saved = asyncio.Event()
    release = asyncio.Event()
    checkpoint = AgentRunCheckpoint(driver_code="internal", runtime_run_id=str(round_.id),
        status="interrupted", data={"version": 5, "resume_safe": True,
            "effects": [{"tool_name": "synthetic_write", "status": "completed",
                         "result": "Durable synthetic receipt"}] if phase == "effect" else []})

    async def run(turn):
        if phase == "effect":
            assert await turn.assert_fresh_before_effect()
        entered.set()
        try:
            if phase == "effect":
                await release.wait()
                from app.conversation.preparation import ConversationSuspended

                raise ConversationSuspended
            else:
                await asyncio.Event().wait()
        finally:
            await turn.save_checkpoint(checkpoint)
            saved.set()

    monkeypatch.setattr(controller, "run", run)
    monkeypatch.setattr(facade, "publish_runtime_event", AsyncMock())
    monkeypatch.setattr(facade, "publish_round_activity", AsyncMock())
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    monkeypatch.setattr(scheduler, "_scheduler_work", None)
    monkeypatch.setattr(scheduler, "_running", {})
    worker = asyncio.create_task(scheduler._execute(round_.id, old_token))
    await asyncio.wait_for(entered.wait(), 2)
    if phase == "effect":
        scheduler._running[worker] = round_.id
        stopping = asyncio.create_task(scheduler.stop())
        await asyncio.sleep(0)
        assert not worker.done() and not stopping.done()
        release.set()
        await asyncio.wait_for(stopping, 2)
        assert worker.cancelled()
    else:
        worker.cancel()
        with pytest.raises(asyncio.CancelledError):
            await asyncio.wait_for(worker, 2)
    assert saved.is_set()
    await db.refresh(round_)
    assert round_.status == "FROZEN" and round_.lease_token is None
    links = list(await db.scalars(select(ConversationRoundMessage).where(
        ConversationRoundMessage.round_id == round_.id, ConversationRoundMessage.role == "input")))
    assert all(link.consumed_at is None for link in links)
    attempts = list(await db.scalars(select(ConversationRoundAttempt).where(
        ConversationRoundAttempt.round_id == round_.id)))
    assert len(attempts) == 1 and attempts[0].status == "INTERRUPTED" and attempts[0].finished_at is not None
    reclaimed = await claim_next_round("replacement-worker")
    resumed = await build_turn(reclaimed.id, lease_token=reclaimed.lease_token)
    assert resumed.resume_checkpoint == checkpoint


@pytest.mark.asyncio
@pytest.mark.parametrize("effect_started", [False, True])
async def test_new_input_after_shutdown_preserves_the_before_after_effect_boundary(db, effect_started):
    from app.agent import AgentRunCheckpoint

    agent, connection, room = await _scope(db)
    first = await _message(db, connection, room, 1, "Prepare the original report")
    assert await admit_message(first, agent_id=agent.id, connection_id=connection.id)
    previous = await claim_next_round("original-worker")
    turn = await build_turn(previous.id, lease_token=previous.lease_token)
    if effect_started:
        assert await turn.assert_fresh_before_effect()
        await turn.save_checkpoint(AgentRunCheckpoint(driver_code="internal", runtime_run_id=str(previous.id),
            status="interrupted", data={"version": 5, "resume_safe": True,
                                        "effects": [{"status": "completed", "result": "Saved report"}]}))
    await conversation_service.interrupt_round(previous.id, lease_token=previous.lease_token)
    second = await _message(db, connection, room, 2, "Use the revised figures")
    assert await admit_message(second, agent_id=agent.id, connection_id=connection.id)
    resumed = await claim_next_round("replacement-worker")
    latest = await build_turn(resumed.id, lease_token=resumed.lease_token)
    assert "Use the revised figures" in latest.objective
    assert ("Prepare the original report" in latest.objective) is (not effect_started)
    assert (resumed.id != previous.id) is effect_started


@pytest.mark.asyncio
@pytest.mark.parametrize("receipt_kind", ["none", "final", "other"])
async def test_response_delivery_recovery_never_sends_twice(db, monkeypatch, receipt_kind):
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "Read a synthetic report")
    assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("delivery-worker")
    await build_turn(round_.id, lease_token=round_.lease_token)
    round_.delivery_state = "SENDING"
    round_.effect_started = True
    round_.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    receipt_saved = receipt_kind == "final"
    if receipt_kind != "none":
        response = await _message(db, connection, room, 2, "Synthetic response")
        response.direction = "outbound"
        response.status = "sent"
        response.metadata_ = {CONVERSATION_ROUND_METADATA_KEY: str(round_.id),
                              CONVERSATION_OUTPUT_PENDING_METADATA_KEY: receipt_saved}
    await db.commit()
    transport = AsyncMock()
    monkeypatch.setattr("app.messenger.get_messenger", transport)
    # Notification recovery must leave the active execution's lease to its owner.
    assert await claim_next_round_notification() is None
    assert await claim_next_round("recovery-worker") is None
    await db.refresh(round_)
    assert round_.status == ("SUCCEEDED" if receipt_saved else "ERROR_RESOLVED")
    assert round_.delivery_state == ("DELIVERED" if receipt_saved else "UNKNOWN")
    assert await claim_next_round_notification() is None
    transport.assert_not_awaited()
    outputs = list(await db.scalars(select(ConversationRoundMessage).where(
        ConversationRoundMessage.round_id == round_.id, ConversationRoundMessage.role == "output")))
    assert len(outputs) == int(receipt_saved)


@pytest.mark.asyncio
async def test_failed_dispatch_transaction_records_uncertain_delivery(db, monkeypatch):
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "Synthetic question")
    await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    turn = await claim_next_round("synthetic-worker")
    round_id, token = turn.id, turn.lease_token
    sends = []

    async def send(room_id, text, **_options):
        sends.append(text)
        # The transport accepted the response, then a local SQL operation failed.
        await db.execute(sql_text("SELECT 1 / 0"))

    monkeypatch.setattr("app.messenger.get_messenger", AsyncMock(return_value=SimpleNamespace(send_to_room=send)))
    assert await complete_round(round_id, ConversationOutcome(text="Synthetic reply"), lease_token=token) == "DELIVERY_UNKNOWN"
    assert await claim_next_round("replacement-worker") is None
    assert await claim_next_round_notification() is None
    await db.refresh(turn)
    assert (turn.status, turn.delivery_state, turn.lease_token) == ("ERROR_RESOLVED", "UNKNOWN", None)
    assert sends == ["Synthetic reply"]


@pytest.mark.asyncio
async def test_round_lease_renews_only_for_its_exact_owner(db: AsyncSession) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "travail en cours")
    assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("lease-worker")
    assert round_ is not None
    assert round_.lease_token is not None
    lease_token = round_.lease_token
    previous_expiry = round_.lease_expires_at

    assert await renew_round_lease(round_.id, round_.lease_token)
    await db.refresh(round_)
    assert previous_expiry is not None
    assert round_.lease_expires_at is not None
    assert round_.lease_expires_at >= previous_expiry
    assert not await renew_round_lease(round_.id, uuid4())
    assert not await round_attempt_succeeded(round_.id, lease_token)

    assert await complete_round(
        round_.id, ConversationOutcome(text=""), lease_token=lease_token,
    ) == "SUCCEEDED"
    assert not await renew_round_lease(round_.id, lease_token)
    assert await round_attempt_succeeded(round_.id, lease_token)
    assert not await round_attempt_succeeded(round_.id, uuid4())


@pytest.mark.asyncio
async def test_successful_round_finishes_its_stream_when_heartbeat_observes_released_lease(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch,
) -> None:
    from app.conversation import controller, facade, scheduler
    from app.conversation.contracts import ConversationRuntimeEvent

    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "ça va ?")
    assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("completion-worker")
    assert round_ is not None and round_.lease_token is not None
    lease_token = round_.lease_token
    sent: list[tuple[UUID | str, str]] = []
    _install_messenger(monkeypatch, db, connection, room, sent)
    publishing = asyncio.Event()
    release_publication = asyncio.Event()
    heartbeat_finished = asyncio.Event()
    events: list[ConversationRuntimeEvent] = []
    original_heartbeat = scheduler._heartbeat_round

    @asynccontextmanager
    async def test_db_session() -> AsyncIterator[None]:
        # The action is suspended after commit while the heartbeat uses this session.
        yield

    async def publish_message(_message: Message) -> None:
        publishing.set()
        await release_publication.wait()

    async def publish_runtime_event(
        _room_id: UUID, event: ConversationRuntimeEvent,
    ) -> None:
        events.append(event)

    async def heartbeat(round_id: UUID, token: UUID) -> None:
        await publishing.wait()
        try:
            await original_heartbeat(round_id, token)
        finally:
            heartbeat_finished.set()

    monkeypatch.setattr(scheduler, "get_db_session", test_db_session)
    monkeypatch.setattr(scheduler, "_heartbeat_round", heartbeat)
    monkeypatch.setattr(controller, "run", AsyncMock(return_value=ConversationOutcome(
        text="Ça va bien !", execution_result=AIResult(prompt="ça va ?", result="Ça va bien !"),
    )))
    monkeypatch.setattr(facade, "publish_round_activity", AsyncMock())
    monkeypatch.setattr(facade, "publish_runtime_event", publish_runtime_event)
    monkeypatch.setattr(message_sent, "send_async", publish_message)
    worker = asyncio.create_task(scheduler._execute(round_.id, lease_token))
    try:
        async with asyncio.timeout(15):
            await heartbeat_finished.wait()
            # Keep publication pending while the scheduler handles the heartbeat.
            await asyncio.wait({worker}, timeout=0.1)
            release_publication.set()
            await worker
        await db.refresh(round_)
        assert round_.status == "SUCCEEDED"
        assert round_.delivery_state == "DELIVERED"
        assert sent == [(room.id, "Ça va bien !")]
        terminal = [event for event in events if event.kind == "finished"]
        assert len(terminal) == 1
        assert terminal[0].success is True
        assert terminal[0].result is not None
        assert terminal[0].result.success is True
        assert terminal[0].result.result == "Ça va bien !"
    finally:
        release_publication.set()
        worker.cancel()
        await asyncio.gather(worker, return_exceptions=True)


@pytest.mark.asyncio
async def test_terminal_round_reconciles_orphaned_running_llm_call(
    db: AsyncSession,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "réponse interrompue")
    assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("orphaned-call-worker")
    assert round_ is not None
    call = LLMCall(
        conversation_round_id=round_.id,
        agent_run_id=round_.id,
        agent_id=agent.id,
        status="running",
        stream=True,
        response_text="réponse partielle conservée",
    )
    db.add(call)
    await db.flush()
    assert await complete_round(round_.id, ConversationOutcome(text=""), lease_token=round_.lease_token) == "SUCCEEDED"

    assert await reconcile_terminal_round_llm_calls() == 1
    await db.refresh(call)
    assert call.status == "cancelled"
    assert call.completed_at is not None
    assert call.response_text == "réponse partielle conservée"
    assert "conversation round became terminal" in str(call.error)


@pytest.mark.asyncio
async def test_terminal_freshness_guard_releases_its_transaction(
    db: AsyncSession,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "travail long")
    assert await admit_message(
        message, agent_id=agent.id, connection_id=connection.id
    )
    round_ = await claim_next_round("terminal-guard-worker")
    assert round_ is not None
    await build_turn(round_.id, lease_token=round_.lease_token)
    assert await complete_round(
        round_.id, ConversationOutcome(text=""),
        lease_token=round_.lease_token,
    ) == "SUCCEEDED"
    assert not db.in_transaction()

    assert not await mark_effect_if_fresh(round_.id, lease_token=round_.lease_token)

    # A rejected guard used to leave SELECT ... FOR UPDATE open in the caller's
    # session, blocking every subsequent LLMCall correlated to this round.
    assert not db.in_transaction()


@pytest.mark.asyncio
async def test_successful_retry_clears_the_previous_round_error(
    db: AsyncSession,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "réessaie")
    assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("retry-success-worker")
    assert round_ is not None
    round_.last_error = "Conversation round execution timed out."
    await db.commit()

    assert await complete_round(
        round_.id,
        ConversationOutcome(text=""),
        lease_token=round_.lease_token,
    ) == "SUCCEEDED"

    await db.refresh(round_)
    assert round_.status == "SUCCEEDED"
    assert round_.last_error is None


@pytest.mark.asyncio
@pytest.mark.parametrize("topic_mode", ["manual", "detected", "unknown", "cleared"])
async def test_completed_round_links_persisted_outgoing_message(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
    topic_mode: str,
) -> None:
    from tests.sql_reads import measured_reads

    agent, connection, room = await _scope(db)
    topic = Topic(title="Sujet explicite", description="", keywords=[])
    db.add(topic)
    await db.flush()
    message = await _message(db, connection, room, 1, "bonjour")
    expected_topic_id = topic.id if topic_mode in {"manual", "detected"} else None
    expected_override = topic_mode in {"manual", "cleared"}
    message.topic_id = expected_topic_id
    message.topic_overridden = expected_override
    await db.flush()
    assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("output-worker")
    assert round_ is not None
    assert round_.topic_id == expected_topic_id
    sent: list[tuple[UUID | str, str]] = []
    publish_events: list[bool] = []
    _install_messenger(
        monkeypatch,
        db,
        connection,
        room,
        sent,
        publish_events=publish_events,
    )

    published: list[UUID] = []

    async def observe_committed_output(message: Message) -> None:
        assert not db.in_transaction()
        assert message.text == "salut"
        assert message.topic_id == expected_topic_id
        assert message.topic_overridden is expected_override
        assert CONVERSATION_OUTPUT_PENDING_METADATA_KEY not in message.metadata_
        link = await db.scalar(
            select(ConversationRoundMessage).where(
                ConversationRoundMessage.round_id == round_.id,
                ConversationRoundMessage.message_id == message.id,
                ConversationRoundMessage.role == "output",
            )
        )
        assert link is not None
        published.append(message.id)
        await db.commit()

    message_sent.connect(observe_committed_output)

    try:
        async with measured_reads(db, "complete conversation and observe published link") as reads:
            assert await complete_round(
                round_.id,
                ConversationOutcome(text="salut"),
                lease_token=round_.lease_token,
            ) == "SUCCEEDED"
    finally:
        message_sent.disconnect(observe_committed_output)
    assert len(reads) <= 9
    assert sent == [(room.id, "salut")]
    assert publish_events == [False]
    output = await db.scalar(
        select(ConversationRoundMessage).where(
            ConversationRoundMessage.round_id == round_.id,
            ConversationRoundMessage.role == "output",
        )
    )
    assert output is not None and output.response_sequence == 1
    stored = await db.get(Message, output.message_id)
    assert stored is not None and stored.text == "salut"
    assert stored.topic_id == expected_topic_id
    assert stored.topic_overridden is expected_override
    assert stored.metadata_[CONVERSATION_ROUND_METADATA_KEY] == str(round_.id)
    assert CONVERSATION_OUTPUT_PENDING_METADATA_KEY not in stored.metadata_
    assert published == [stored.id]


def test_completed_round_uses_only_all_text_ai_messages() -> None:
    result = AIResult(
        prompt="Répondre",
        result="NE PAS UTILISER CE CHAMP",
        messages=[
            AIMessage(type="text", content="Première partie."),
            AIMessage(
                type="tool",
                tool_name="search",
                content="Détail technique masqué",
            ),
            AIMessage(type="text", content="Deuxième partie."),
        ],
    )

    assert conversation_service._conversation_response_text(  # pyright: ignore[reportPrivateUsage]
        ConversationOutcome(
            text="Réponse finale de secours",
            execution_result=result,
        )
    ) == "Première partie.\n\nDeuxième partie."


def test_completed_round_falls_back_to_outcome_text_for_tool_only_trace() -> None:
    acknowledgement = "J’ai créé et lancé le travail « Dire bonjour »."
    result = AIResult(
        prompt="@work dis bonjour",
        result=acknowledgement,
        messages=[
            AIMessage(
                type="tool",
                tool_name="work_submit",
                content="Work admission completed",
            )
        ],
    )

    assert conversation_service._conversation_response_text(  # pyright: ignore[reportPrivateUsage]
        ConversationOutcome(
            text=acknowledgement,
            effect_started=True,
            execution_result=result,
        )
    ) == acknowledgement


@pytest.mark.asyncio
async def test_room_topic_flows_to_round_and_response_without_becoming_an_override(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    agent, connection, room = await _scope(db)
    topic = Topic(title="Topic de room", description="", keywords=[])
    db.add(topic)
    await db.flush()
    room.topic_id = topic.id
    message = await _message(db, connection, room, 1, "bonjour")
    assert message.topic_id is None
    assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("room-topic-worker")
    assert round_ is not None
    assert round_.topic_id == topic.id

    sent: list[tuple[UUID | str, str]] = []
    _install_messenger(monkeypatch, db, connection, room, sent)
    assert await complete_round(
        round_.id,
        ConversationOutcome(text="réponse"),
        lease_token=round_.lease_token,
    ) == "SUCCEEDED"
    output = await db.scalar(
        select(Message)
        .join(
            ConversationRoundMessage,
            ConversationRoundMessage.message_id == Message.id,
        )
        .where(
            ConversationRoundMessage.round_id == round_.id,
            ConversationRoundMessage.role == "output",
        )
    )
    assert output is not None
    assert output.topic_id is None
    assert output.topic_overridden is False


@pytest.mark.asyncio
async def test_terminal_process_notification_uses_link_directly(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "lance l'export")
    assert await admit_message(
        message, agent_id=agent.id, connection_id=connection.id, language="fr"
    )
    round_ = await claim_next_round("process-worker")
    assert round_ is not None
    definition = ProcessDefinition(
        agent_id=agent.id,
        service_id=connection.service_id,
        engine_process_id=f"workflow-{uuid4()}",
        label="Export nocturne",
    )
    db.add(definition)
    await db.flush()
    run = ProcessRun(
        process_id=definition.id,
        launcher_agent_id=agent.id,
        launch_snapshot={"process_label": definition.label},
        engine_code=f"engine-{uuid4()}",
        correlation_id=f"correlation-{uuid4()}",
        callback_token=f"callback-{uuid4()}",
        status="error",
        input={},
        engine_metadata={},
        error_message="La génération du fichier a échoué.",
        output={"partial_file": f"file://{uuid4()}"},
    )
    db.add(run)
    await db.flush()
    link = ConversationProcessLink(
        round_id=round_.id,
        process_run_id=run.id,
        action_key=f"process-{uuid4()}",
    )
    db.add(link)
    await db.commit()

    sent: list[tuple[UUID | str, str]] = []
    transaction_states: list[bool] = []
    _install_messenger(
        monkeypatch,
        db,
        connection,
        room,
        sent,
        transaction_states,
    )
    assert await claim_next_process_notification() == link.id
    await deliver_process_notification(link.id)
    await db.refresh(link)
    assert link.notification_state == "DELIVERED"
    assert link.notification_message_id is not None
    assert transaction_states == [False]
    assert sent == [
        (
            room.id,
            "Export nocturne — arrêté avec l’état error.\n\n"
            "La génération du fichier a échoué.",
        )
    ]


@pytest.mark.asyncio
async def test_terminal_work_failure_creates_message_with_redacted_cause(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "prépare le rapport")
    assert await admit_message(
        message, agent_id=agent.id, connection_id=connection.id, language="fr"
    )
    round_ = await claim_next_round("work-worker")
    assert round_ is not None
    work = Work(
        label="Rapport mensuel",
        objective="Préparer le rapport.",
        status=WorkStatus.ERROR,
        agent_id=agent.id,
        messenger_connection_id=connection.id,
        message_platform="telegram",
        message_group_id=room.external_id,
        attempt_count=1,
        last_error="HTTP 401 api_key=sk-live-secret123",
        execution_result={
            "prompt": "Préparer le rapport.",
            "result": "Le rapport est en cours.",
            "success": False,
            "cost": 0.0,
            "failure": {"code": "configuration", "message": "HTTP 401 api_key=sk-live-secret123"},
        },
    )
    db.add(work)
    await db.flush()
    attempt = WorkAttempt(
        work_id=work.id,
        attempt_number=1,
        phase=WorkStatus.DISPATCH.value,
        status=WorkAttemptStatus.ERROR.value,
        worker_id="work-worker",
        lease_token=uuid4(),
        error=work.last_error,
    )
    link = ConversationWorkLink(
        round_id=round_.id,
        work_id=work.id,
        action_key=f"work-{uuid4()}",
        notification_work_attempt_count=0,
    )
    db.add_all([attempt, link])
    await db.commit()

    sent: list[tuple[UUID | str, str]] = []
    transaction_states: list[bool] = []
    _install_messenger(
        monkeypatch,
        db,
        connection,
        room,
        sent,
        transaction_states,
    )

    assert await claim_next_work_notification() == link.id
    await deliver_work_notification(link.id)
    await db.refresh(link)

    assert link.notification_state == "DELIVERED"
    assert link.notification_message_id is not None
    assert link.notification_work_attempt_count == 1
    assert transaction_states == [False]
    assert sent == [
        (
            room.id,
            "⚠️ Un problème s’est produit pendant le travail « Rapport mensuel » et "
            "je n’ai pas pu la terminer.\n\nCause : HTTP 401 api_key=[redacted]",
        )
    ]

    work.attempt_count = 2
    retry_attempt = WorkAttempt(
        work_id=work.id,
        attempt_number=2,
        phase=WorkStatus.DISPATCH.value,
        status=WorkAttemptStatus.ERROR.value,
        worker_id="work-worker-retry",
        lease_token=uuid4(),
        error="HTTP 503 provider unavailable",
    )
    work.last_error = retry_attempt.error
    work.execution_result = {
        "prompt": "Préparer le rapport.",
        "result": retry_attempt.error,
        "success": False,
        "cost": 0.0,
    }
    db.add(retry_attempt)
    await db.commit()

    assert await claim_next_work_notification() == link.id
    await deliver_work_notification(link.id)
    await db.refresh(link)
    assert link.notification_work_attempt_count == 2
    assert transaction_states == [False, False]
    assert len(sent) == 2
    assert "HTTP 503 provider unavailable" in sent[1][1]


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", [
    "native_idle", "native_leased", "native_expired", "wrong_link", "wrong_worker", "historical",
    "native_create", "legacy_create", "native_plan", "legacy_plan",
])
async def test_work_notification_uses_the_current_native_attempt_and_exact_link(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch, scenario: str,
) -> None:
    from app.work.models import NATIVE_TEXT_LEASE_OWNER

    agent, connection, room = await _scope(db)
    now = datetime.now(timezone.utc)
    round_ = ConversationRound(room_id=room.id, status="SUCCEEDED", language="en",
                               delivery_state="DELIVERED", finished_at=now)
    phase = WorkStatus.DISPATCH
    if scenario in {"native_create", "legacy_create"}:
        phase = WorkStatus.CREATE
    elif scenario in {"native_plan", "legacy_plan"}:
        phase = WorkStatus.PLAN
    failed = phase != WorkStatus.DISPATCH
    attempt_number = 1 if phase == WorkStatus.CREATE else 2
    work = Work(
        label="Synthetic work", status=WorkStatus.ERROR if failed else WorkStatus.SUCCESS,
        agent_id=agent.id, attempt_count=attempt_number, feedback="Synthetic result",
        lease_owner=NATIVE_TEXT_LEASE_OWNER,
    )
    db.add_all([round_, work])
    await db.flush()
    link_id = uuid4()
    leased = scenario in {"native_leased", "native_expired"}
    notification_lease = uuid4() if leased else None
    expiry = now + timedelta(minutes=-1 if scenario == "native_expired" else 1) if leased else None
    link = ConversationWorkLink(
        id=link_id, round_id=round_.id, work_id=work.id,
        action_key="direct-submit:0123456789abcdef0123456789abcdef",
        notification_state="SENDING" if leased else "IDLE",
        notification_lease_token=notification_lease, notification_lease_expires_at=expiry,
        notification_work_attempt_count=2 if leased else 0,
    )
    worker = (
        "python-work-worker" if scenario in {"wrong_worker", "historical"} or scenario.startswith("legacy_")
        else NATIVE_TEXT_LEASE_OWNER
    )
    data = {"native_chat_work_link": str(uuid4() if scenario == "wrong_link" else link_id)}
    attempt = WorkAttempt(
        work_id=work.id, attempt_number=attempt_number, phase=phase.value,
        status=WorkAttemptStatus.ERROR.value if failed else WorkAttemptStatus.SUCCESS.value,
        worker_id=worker, lease_token=uuid4(), finished_at=now,
        data=data if scenario != "historical" else {},
    )
    db.add_all([link, attempt])
    if scenario == "historical":
        db.add(WorkAttempt(
            work_id=work.id, attempt_number=1, phase="DISPATCH", status=WorkAttemptStatus.SUCCESS.value,
            worker_id=NATIVE_TEXT_LEASE_OWNER, lease_token=uuid4(), finished_at=now, data=data,
        ))
    await db.commit()
    sent: list[tuple[UUID | str, str]] = []
    _install_messenger(monkeypatch, db, connection, room, sent)

    if scenario == "native_leased":
        await deliver_work_notification(link_id)
    elif scenario.startswith("native_"):
        assert await claim_next_work_notification() is None
    else:
        assert await claim_next_work_notification() == link_id
        await deliver_work_notification(link_id)
    await db.refresh(link)

    if scenario.startswith("native_"):
        assert link.notification_state == ("SENDING" if leased else "IDLE")
        assert link.notification_lease_token == notification_lease
        assert link.notification_lease_expires_at == expiry
        assert link.notification_message_id is None and not sent
    else:
        assert link.notification_state == "DELIVERED"
        assert link.notification_message_id is not None
        if failed:
            [(recipient, text)] = sent
            assert recipient == room.id and "Synthetic result" in text
        else:
            assert sent == [(room.id, "Synthetic result")]


@pytest.mark.asyncio
@pytest.mark.parametrize("attachment_failure", [None, "metadata", "metadata_database", "transfer", "receipt", "projection", "timeout", "working_set"])
async def test_terminal_work_success_delivers_its_result_once(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
    attachment_failure: str | None,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "calcule")
    assert await admit_message(
        message, agent_id=agent.id, connection_id=connection.id, language="fr"
    )
    round_ = await claim_next_round("successful-work-worker")
    assert round_ is not None
    result_text = "4 + 3 = 7."
    working_set = WorkingSet()
    if attachment_failure is not None:
        source_uri = "affine-test://synthetic-workspace/synthetic-image"
        result_text += f" Illustration : {source_uri}"
        if attachment_failure not in {"metadata", "metadata_database", "timeout"}:
            working_set.resources.append(WorkingResource(
                resource_type="artifact", role="final_artifact", reference=source_uri,
                label="illustration.png", metadata={"produced": True},
            ))
        failure = httpx.HTTPStatusError(
            "AFFiNE download failed (HTTP 403).",
            request=httpx.Request("GET", "https://files.example.test/image"),
            response=httpx.Response(403),
        )
        monkeypatch.setattr("app.conversation.artifact_delivery.resource_info", AsyncMock(side_effect=failure))
        transfer = AsyncMock(return_value=DeliveredResource(
            source_uri=source_uri, uri="chat-test://room/illustration", name="illustration.png",
            media_type="image/png", size=12,
        ))
        if attachment_failure == "transfer":
            transfer.side_effect = failure
        monkeypatch.setattr("app.file_share.deliver_resource_to_messenger", transfer)
        if attachment_failure == "receipt":
            monkeypatch.setattr("app.work.upsert_working_resource", AsyncMock(side_effect=RuntimeError("Receipt unavailable")))
        if attachment_failure == "projection":
            monkeypatch.setattr("app.conversation.artifact_delivery.resolve_presented_artifacts", AsyncMock(side_effect=LookupError("Optional projection failed")))
        if attachment_failure == "timeout":
            async def slow_metadata(*_args):
                await asyncio.Event().wait()

            monkeypatch.setattr("app.conversation.artifact_delivery.resource_info", slow_metadata)
            monkeypatch.setattr(conversation_service, "WORK_NOTIFICATION_ARTIFACT_TIMEOUT_SECONDS", 0.01)
        if attachment_failure == "metadata_database":
            async def failed_metadata(*_args):
                await db.execute(sql_text("SELECT 1 / 0"))

            monkeypatch.setattr("app.conversation.artifact_delivery.resource_info", failed_metadata)
    work = Work(
        label="Calcul",
        objective="Calcule 4 + 3.",
        status=WorkStatus.SUCCESS,
        agent_id=agent.id,
        messenger_connection_id=connection.id,
        message_platform="telegram",
        message_group_id=room.external_id,
        attempt_count=1,
        feedback=result_text,
        data={"working_set": working_set.model_dump(mode="json")},
        execution_result={
            "prompt": "Calcule 4 + 3.",
            "result": result_text,
            "success": True,
            "cost": 0.0,
        },
    )
    if attachment_failure == "working_set":
        work.data = {"working_set": {"resources": [{"resource_type": "invalid"}]}}
    db.add(work)
    await db.flush()
    db.add_all(
        [
            WorkAttempt(
                work_id=work.id,
                attempt_number=1,
                phase=WorkStatus.DISPATCH.value,
                status=WorkAttemptStatus.SUCCESS.value,
                worker_id="successful-work-worker",
                lease_token=uuid4(),
            ),
            ConversationWorkLink(
                round_id=round_.id,
                work_id=work.id,
                action_key=f"work-{uuid4()}",
                notification_work_attempt_count=0,
            ),
        ]
    )
    await db.commit()

    sent: list[tuple[UUID | str, str]] = []
    transaction_states: list[bool] = []
    _install_messenger(
        monkeypatch,
        db,
        connection,
        room,
        sent,
        transaction_states,
    )

    link = await db.scalar(
        select(ConversationWorkLink).where(ConversationWorkLink.work_id == work.id)
    )
    assert link is not None
    link_id = link.id
    room_id = room.id
    assert await claim_next_work_notification() == link.id
    await deliver_work_notification(link_id)
    await db.refresh(link)

    assert sent == [(room_id, result_text)]
    assert transaction_states == [False]
    assert link.notification_state == "DELIVERED"
    assert link.notification_message_id is not None
    assert link.notification_work_attempt_count == 1
    assert await claim_next_work_notification() is None
    await deliver_work_notification(link.id)
    assert len(sent) == 1


@pytest.mark.asyncio
@pytest.mark.parametrize("already_uploaded", [False, True])
@pytest.mark.parametrize("text_already_delivered", [False, True])
@pytest.mark.parametrize("attachment_unavailable", [False, True])
async def test_terminal_work_copies_presented_provider_file_to_origin_room(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
    already_uploaded: bool,
    text_already_delivered: bool,
    attachment_unavailable: bool,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "crée une page")
    assert await admit_message(
        message, agent_id=agent.id, connection_id=connection.id, language="fr"
    )
    round_ = await claim_next_round("artifact-work-worker")
    assert round_ is not None
    source_uri = "nextcloud://foreign-room/attachment-12"
    working_set = WorkingSet(
        resources=[
            WorkingResource(
                resource_type="artifact",
                role="final_artifact",
                reference=source_uri,
                label="index.html",
                metadata={
                    "source": "console://index.html",
                    "delivery_destination": "other-user",
                    "delivered": True,
                },
            ),
            WorkingResource(
                resource_type="delivery_receipt",
                role="delivery_receipt:console://index.html",
                reference="messenger_send_file_to_user:other-user:console://index.html",
                label="index.html",
                metadata={
                    "destination": "other-user",
                    "filename": "console://index.html",
                    "uri": source_uri,
                    "tool": "messenger_send_file_to_user",
                },
            ),
        ]
    )
    work = Work(
        label="Page HTML",
        objective="Crée index.html.",
        status=WorkStatus.SUCCESS,
        agent_id=agent.id,
        messenger_connection_id=connection.id,
        message_platform="internal",
        message_group_id=room.external_id,
        attempt_count=1,
        data={
            "origin": "conversation",
            "working_set": working_set.model_dump(mode="json"),
        },
        execution_result={
            "prompt": "Crée index.html.",
            "result": f"Votre fichier : {source_uri}",
            "success": True,
            "cost": 0.0,
        },
    )
    db.add(work)
    await db.flush()
    link = ConversationWorkLink(
        round_id=round_.id,
        work_id=work.id,
        action_key=f"work-{uuid4()}",
        notification_work_attempt_count=0,
    )
    db.add_all(
        [
            WorkAttempt(
                work_id=work.id,
                attempt_number=1,
                phase=WorkStatus.DISPATCH.value,
                status=WorkAttemptStatus.SUCCESS.value,
                worker_id="artifact-work-worker",
                lease_token=uuid4(),
            ),
            link,
        ]
    )
    await db.commit()

    if already_uploaded:
        from app.file_share import ResourceContext, resource_create
        from app.file_share import resource_service
        from app.file_share.messenger_transport import MessengerFileTransport

        uploaded_id = uuid4()
        upload = AsyncMock(return_value=SimpleNamespace(
            id=uuid4(), room=room,
            files=[SimpleNamespace(id=uploaded_id, name="index.html")],
        ))
        transport = MessengerFileTransport(SimpleNamespace(upload_file_path=upload))
        monkeypatch.setattr(resource_service, "resolve_resource_transport_with_service",
                            AsyncMock(return_value=(transport, "messenger")))
        mutation = await resource_create(
            ResourceContext(agent_id=agent.id, runtime="hermes", work_id=work.id),
            f"chat-test://{room.id}/index.html", b"<html>page</html>",
        )
        source_uri = mutation.uri
        work.execution_result = {**work.execution_result, "result": f"Votre fichier : {source_uri}"}
        # The image tool returns the URI without a generic artifact effect. Only
        # the receipt written by resource_create proves delivery after a reload.
        from app.file_share import ResourceDescriptor
        monkeypatch.setattr("app.conversation.artifact_delivery.resource_info", AsyncMock(
            return_value=ResourceDescriptor(uri=source_uri, name="index.html")))
        await db.commit()
        await db.refresh(work)
        assert upload.await_count == 1

    sent: list[tuple[UUID | str, str]] = []
    _install_messenger(monkeypatch, db, connection, room, sent)
    if text_already_delivered:
        work.execution_result = {
            **work.execution_result,
            "messages": [{
                "type": "tool", "tool_name": "messenger_room_send_message",
                "tool_arguments": {"room_id": room.external_id, "message": work.execution_result["result"]},
                "success": True, "content": "Delivered.",
            }],
        }
        await db.commit()
    delivery = AsyncMock(
        return_value=DeliveredResource(
            source_uri=source_uri,
            uri=f"chat-test://{room.external_id}/copied-attachment",
            name="index.html",
            media_type="text/html",
            size=42,
        )
    )
    if attachment_unavailable:
        delivery.side_effect = httpx.ReadTimeout("Attachment provider unavailable")
    import app.file_share as file_share_package

    monkeypatch.setattr(
        file_share_package,
        "deliver_resource_to_messenger",
        delivery,
    )

    claimed = await claim_next_work_notification()
    if text_already_delivered and already_uploaded:
        assert claimed is None
    else:
        assert claimed == link.id
        await deliver_work_notification(link.id)
    await db.refresh(work)
    await db.refresh(link)

    expected_text = f"Votre fichier : {source_uri}" if attachment_unavailable and not already_uploaded else "Votre fichier : index.html"
    assert sent == ([] if text_already_delivered else [(room.id, expected_text)])
    assert delivery.await_count == (0 if already_uploaded else 1)
    if not already_uploaded:
        resource_ctx, _messenger, target_room, delivered_source = delivery.await_args.args
        assert resource_ctx.work_id == work.id
        assert target_room == room.id
        assert delivered_source == source_uri
    receipts = [
        item
        for item in parse_working_set(work).active()
        if item.resource_type == "delivery_receipt"
        and item.metadata.get("tool") == "conversation_work_notification"
    ]
    assert len(receipts) == (0 if already_uploaded or attachment_unavailable else 1)
    if receipts:
        assert receipts[0].metadata["destination_room_id"] == str(room.id)
        assert receipts[0].metadata["connection_id"] == connection.id
    assert link.notification_state == ("SKIPPED" if text_already_delivered else "DELIVERED")
    assert await claim_next_work_notification() is None


@pytest.mark.asyncio
@pytest.mark.parametrize("delivered_text", ["résultat", "progression", "failed", "another_room"])
async def test_terminal_work_success_skips_only_an_already_delivered_result(
    db: AsyncSession,
    delivered_text: str,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "travaille")
    assert await admit_message(
        message, agent_id=agent.id, connection_id=connection.id, language="fr"
    )
    round_ = await claim_next_round(f"delivery-proof-{delivered_text}")
    assert round_ is not None
    result_text = "Travail terminé."
    sent_text = "Je commence." if delivered_text == "progression" else result_text
    work = Work(
        label="Travail",
        status=WorkStatus.SUCCESS,
        agent_id=agent.id,
        attempt_count=1,
        execution_result={
            "prompt": "Travaille.",
            "result": result_text,
            "success": True,
            "cost": 0.0,
            "messages": [
                {
                    "type": "tool",
                    "tool_name": "messenger_room_send_message",
                    "tool_arguments": {
                        "room_id": "another-room" if delivered_text == "another_room" else room.external_id,
                        "message": sent_text,
                    },
                    "content": "Message envoyé.",
                    "success": delivered_text != "failed",
                }
            ],
        },
    )
    db.add(work)
    await db.flush()
    link = ConversationWorkLink(
        round_id=round_.id,
        work_id=work.id,
        action_key=f"work-{uuid4()}",
        notification_work_attempt_count=0,
    )
    db.add_all(
        [
            WorkAttempt(
                work_id=work.id,
                attempt_number=1,
                phase=WorkStatus.DISPATCH.value,
                status=WorkAttemptStatus.SUCCESS.value,
                worker_id="delivery-proof-worker",
                lease_token=uuid4(),
            ),
            link,
        ]
    )
    await db.commit()

    claimed = await claim_next_work_notification()
    await db.refresh(link)
    if delivered_text == "résultat":
        assert claimed is None
        assert link.notification_state == "SKIPPED"
        assert link.notification_work_attempt_count == 1
    else:
        assert claimed == link.id
        assert link.notification_state == "SENDING"


@pytest.mark.asyncio
@pytest.mark.parametrize(("initial_status", "reasons", "action"), [
    (WorkStatus.ERROR, None, "retried"),
    (WorkStatus.DISPATCH, ["user"], "resumed"),
    (WorkStatus.DISPATCH, ["user", "await"], "resumed"),
    (WorkStatus.DISPATCH, [], "resumed"),
    (WorkStatus.DISPATCH, ["await"], "unchanged"),
    (WorkStatus.SUCCESS, None, "retried"),
    (WorkStatus.SUCCESS, None, "unchanged"),
])
async def test_conversation_work_resume_uses_the_durable_state(db, monkeypatch, initial_status, reasons, action):
    from app.conversation import ConversationTurn
    from app.conversation.mcp import work_resume
    from app.services import McpToolContext

    agent, connection, room = await _scope(db)
    original_result = {"prompt": "", "result": "Previous result", "success": initial_status == WorkStatus.SUCCESS}
    data = {"receipt": "existing-effect"}
    if initial_status == WorkStatus.SUCCESS and action == "retried":
        data["objective_blocker"] = "Waiting for a verified source."
    if reasons:
        data["pause_reasons"] = reasons
    work = Work(
        label="Report", objective="<p>Prepare the report.</p>",
        status=initial_status, agent_id=agent.id, paused=reasons is not None,
        messenger_connection_id=connection.id, message_group_id=room.external_id,
        last_error="Source temporarily unavailable" if initial_status == WorkStatus.ERROR else None,
        attempt_count=1, execution_result=original_result, data=data,
    )
    db.add(work)
    await db.commit()
    wake = MagicMock()
    monkeypatch.setattr("app.work.runner.go_next", wake)
    ctx = McpToolContext(
        agent_id=agent.id, runtime="internal", conversation_only=True,
        resources={"conversation_turn": ConversationTurn(
            room_id=room.id, round_id=uuid4(), agent_id=agent.id, language="fr",
            objective="Poursuis ce travail.", messages=(),
            messaging_context={"connection_id": connection.id, "room_id": room.external_id},
        )},
    )

    uri = f"galaris://work/{work.id}"
    original_revision = work.revision
    result = await work_resume(ctx, work_id=uri)

    await db.refresh(work)
    assert result["resource_uri"] == uri
    assert result["action"] == action
    assert work.status == (WorkStatus.DISPATCH if action == "retried" else initial_status)
    assert work.objective == "<p>Prepare the report.</p>"
    assert work.data["receipt"] == "existing-effect"
    assert "objective_blocker" not in work.data
    assert work.data.get("pause_reasons", []) == [reason for reason in reasons or [] if reason != "user"]
    assert work.paused == ("await" in (reasons or []))
    assert work.attempt_count == 1
    assert work.last_error is None
    assert work.execution_result == (None if action == "retried" else original_result)
    assert len(list(await db.scalars(select(Work).where(Work.agent_id == agent.id)))) == 1
    if action == "unchanged":
        assert result["revision"] == original_revision
        wake.assert_not_called()
    else:
        wake.assert_called_once_with(work.id, fast=True)
    wake.reset_mock()
    repeated = await work_resume(ctx, work_id=uri)
    assert repeated["action"] == "unchanged"
    assert repeated["revision"] == result["revision"]
    wake.assert_not_called()


@pytest.mark.asyncio
@pytest.mark.parametrize("initial_status", [WorkStatus.EXEC, WorkStatus.SUCCESS, WorkStatus.ERROR])
async def test_conversation_stop_preserves_terminal_state_on_repeated_request(
    db: AsyncSession, initial_status: WorkStatus,
) -> None:
    from app.conversation import ConversationTurn
    from app.conversation.mcp import work_cancel
    from app.services import McpToolContext

    agent, connection, room = await _scope(db)
    work = Work(
        label="Travail à arrêter",
        status=initial_status,
        agent_id=agent.id,
        last_error="Cause initiale" if initial_status == WorkStatus.ERROR else None,
        execution_result={"prompt": "", "result": "Résultat conservé", "success": True},
        data={"receipt": "existing-effect"},
    )
    db.add(work)
    await db.commit()
    before = (work.revision, work.last_error, work.updated_at)
    ctx = McpToolContext(
        agent_id=agent.id,
        runtime="internal",
        conversation_only=True,
        resources={"conversation_turn": ConversationTurn(
            room_id=room.id, round_id=uuid4(), agent_id=agent.id, language="fr",
            objective="Arrête ce travail", messages=(),
            messaging_context={"connection_id": connection.id, "room_id": room.external_id},
        )},
    )

    first = await work_cancel(ctx, work_id=f"galaris://work/{work.id}")
    await db.commit()
    await db.refresh(work)
    after_first = (work.revision, work.last_error, work.updated_at)
    second = await work_cancel(ctx, work_id=f"galaris://work/{work.id}")
    await db.commit()
    await db.refresh(work)

    expected = WorkStatus.ERROR if initial_status == WorkStatus.EXEC else initial_status
    assert first["status"] == second["status"] == expected.value
    assert first["operational_state"] == second["operational_state"] == "TERMINAL"
    assert first["result"] == second["result"] == "Résultat conservé"
    assert work.status == expected
    assert work.data == {"receipt": "existing-effect"}
    assert (work.revision, work.last_error, work.updated_at) == after_first
    if initial_status != WorkStatus.EXEC:
        assert after_first == before

    # A terminal state must not bypass the agent scope check.
    other_agent, _, _ = await _scope(db)
    other_ctx = McpToolContext(
        agent_id=other_agent.id, runtime="internal", resources=ctx.resources, conversation_only=True,
    )
    with pytest.raises(PermissionError, match="current conversation agent"):
        await work_cancel(other_ctx, work_id=f"galaris://work/{work.id}")


@pytest.mark.asyncio
async def test_cancelled_work_does_not_create_failure_notification(
    db: AsyncSession,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "lance puis arrête")
    assert await admit_message(
        message, agent_id=agent.id, connection_id=connection.id, language="fr"
    )
    round_ = await claim_next_round("cancelled-work-worker")
    assert round_ is not None
    work = Work(
        label="Travail arrêtée",
        status=WorkStatus.ERROR,
        agent_id=agent.id,
        attempt_count=1,
    )
    db.add(work)
    await db.flush()
    db.add_all(
        [
            WorkAttempt(
                work_id=work.id,
                attempt_number=1,
                phase=WorkStatus.DISPATCH.value,
                status=WorkAttemptStatus.CANCELLED.value,
                worker_id="cancelled-work-worker",
                lease_token=uuid4(),
            ),
            ConversationWorkLink(
                round_id=round_.id,
                work_id=work.id,
                action_key=f"work-{uuid4()}",
            ),
        ]
    )
    await db.commit()

    assert await claim_next_work_notification() is None


@pytest.mark.asyncio
async def test_historical_work_failure_is_not_notified_retroactively(
    db: AsyncSession,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "ancien travail")
    assert await admit_message(
        message, agent_id=agent.id, connection_id=connection.id, language="fr"
    )
    round_ = await claim_next_round("historical-work-worker")
    assert round_ is not None
    work = Work(
        label="Ancienne travail en échec",
        status=WorkStatus.ERROR,
        agent_id=agent.id,
        attempt_count=1,
    )
    db.add(work)
    await db.flush()
    db.add_all(
        [
            WorkAttempt(
                work_id=work.id,
                attempt_number=1,
                phase=WorkStatus.DISPATCH.value,
                status=WorkAttemptStatus.ERROR.value,
                worker_id="historical-work-worker",
                lease_token=uuid4(),
                error="ancienne erreur",
            ),
            ConversationWorkLink(
                round_id=round_.id,
                work_id=work.id,
                action_key=f"work-{uuid4()}",
                notification_work_attempt_count=None,
            ),
        ]
    )
    await db.commit()

    assert await claim_next_work_notification() is None


@pytest.mark.asyncio
async def test_unknown_delivery_can_be_resolved_once_without_replaying_effects(db):
    from app.conversation.management_service import resolve_unknown_delivery, DeliveryResolutionConflict
    from app.conversation.models import ConversationDeliveryResolution
    from core.user.models import User

    _, _, room = await _scope(db)
    actor = User(email=f"resolution-{uuid4()}@example.test", display_name="Operator", hashed_password="unused", is_active=True)
    db.add(actor)
    await db.flush()
    round_ = ConversationRound(room_id=room.id, status="SUCCEEDED", delivery_state="UNKNOWN", effect_started=True)
    db.add(round_)
    await db.commit()
    arguments = dict(actor_user_id=actor.id, decision="DELIVERED", evidence="Verified message in recipient channel")
    await resolve_unknown_delivery(round_.id, **arguments)
    await resolve_unknown_delivery(round_.id, **arguments)
    assert round_.status == "SUCCEEDED"
    assert round_.delivery_state == "DELIVERED"
    assert round_.effect_started is True
    records = list(await db.scalars(select(ConversationDeliveryResolution).where(ConversationDeliveryResolution.round_id == round_.id)))
    assert len(records) == 1
    assert records[0].actor_user_id == actor.id
    with pytest.raises(DeliveryResolutionConflict):
        await resolve_unknown_delivery(round_.id, actor_user_id=actor.id, decision="SKIPPED", evidence="Contradictory late resolution")


@pytest.mark.asyncio
async def test_active_delivery_cannot_be_resolved_by_operator(db):
    from app.conversation.management_service import resolve_unknown_delivery, DeliveryResolutionConflict
    _, _, room = await _scope(db)
    round_ = ConversationRound(room_id=room.id, status="RUNNING", delivery_state="SENDING", lease_token=uuid4())
    db.add(round_)
    await db.flush()
    with pytest.raises(DeliveryResolutionConflict):
        await resolve_unknown_delivery(round_.id, actor_user_id=1, decision="SKIPPED", evidence="Still in flight and not resolvable")
    assert round_.delivery_state == "SENDING"


@pytest.mark.asyncio
@pytest.mark.parametrize("kind", ["work", "process"])
@pytest.mark.parametrize("decision", ["DELIVERED", "SKIPPED"])
async def test_notification_resolution_is_scoped_versioned_and_does_not_replay_work(db, kind, decision):
    from app.conversation.management_service import resolve_unknown_notification, DeliveryResolutionConflict
    from app.conversation.models import ConversationNotificationResolution
    from app.conversation.monitoring_service import get_round
    from core.user.models import User

    agent, connection, room = await _scope(db)
    actor = User(email=f"notification-{uuid4()}@example.test", display_name="Operator", hashed_password="unused", is_active=True)
    round_ = ConversationRound(room_id=room.id, status="SUCCEEDED", delivery_state="DELIVERED")
    db.add_all([actor, round_])
    await db.flush()
    if kind == "work":
        work = Work(label="Completed work", status=WorkStatus.ERROR, feedback="Preserved result")
        db.add(work)
        await db.flush()
        link = ConversationWorkLink(round_id=round_.id, work_id=work.id, action_key="notification")
    else:
        definition = ProcessDefinition(agent_id=agent.id, service_id=connection.service_id,
                                       engine_process_id=f"workflow-{uuid4()}", label="Completed work")
        db.add(definition)
        await db.flush()
        work = ProcessRun(process_id=definition.id, launcher_agent_id=agent.id,
                          engine_code="test", correlation_id=str(uuid4()), callback_token="test",
                          status="error", input={}, engine_metadata={}, error_message="Preserved result")
        db.add(work)
        await db.flush()
        link = ConversationProcessLink(round_id=round_.id, process_run_id=work.id, action_key="notification")
    work_status = work.status
    link.notification_state = "UNKNOWN"
    link.notification_attempt_count = 2
    db.add(link)
    await db.commit()
    detail = await get_round(round_.id)
    assert detail is not None
    assert [(item.kind, item.link_id, item.target_id, item.attempt_number) for item in detail.unknown_notifications] == [(kind, link.id, work.id, 2)]
    arguments = dict(kind=kind, link_id=link.id, attempt_number=2, actor_user_id=actor.id,
                     decision=decision, evidence="Verified in the destination channel")
    with pytest.raises(DeliveryResolutionConflict):
        await resolve_unknown_notification(uuid4(), **arguments)
    with pytest.raises(DeliveryResolutionConflict):
        await resolve_unknown_notification(round_.id, **{**arguments, "attempt_number": 1})
    link.notification_lease_token = uuid4()
    await db.flush()
    with pytest.raises(DeliveryResolutionConflict):
        await resolve_unknown_notification(round_.id, **arguments)
    link.notification_lease_token = None
    await db.flush()
    await resolve_unknown_notification(round_.id, **arguments)
    await resolve_unknown_notification(round_.id, **arguments)
    assert link.notification_state == decision
    assert work.status == work_status
    assert round_.delivery_state == "DELIVERED"
    assert not (await get_round(round_.id)).unknown_notifications
    receipt = (await db.scalars(select(ConversationNotificationResolution))).one()
    assert receipt.actor_user_id == actor.id
    assert receipt.evidence == arguments["evidence"]
    with pytest.raises(DeliveryResolutionConflict):
        await resolve_unknown_notification(round_.id, **{**arguments, "decision": "SKIPPED" if decision == "DELIVERED" else "DELIVERED"})
    # A later explicit retry is a distinct delivery; a stale dialog cannot resolve it.
    link.notification_attempt_count = 3
    link.notification_state = "UNKNOWN"
    await db.commit()
    with pytest.raises(DeliveryResolutionConflict):
        await resolve_unknown_notification(round_.id, **arguments)
    await resolve_unknown_notification(round_.id, **{**arguments, "attempt_number": 3})
    assert len(list(await db.scalars(select(ConversationNotificationResolution)))) == 2


@pytest.mark.asyncio
@pytest.mark.parametrize("kind", ["work", "process"])
async def test_remote_success_before_local_commit_recovers_unknown_without_resend(db, monkeypatch, kind):
    """The remote effect cannot be rolled back when recording its receipt fails."""
    from datetime import timedelta
    from sqlalchemy import update
    import app.messenger as messenger_package

    agent, connection, room = await _scope(db)
    round_ = ConversationRound(room_id=room.id, status="SUCCEEDED", delivery_state="DELIVERED")
    db.add(round_)
    await db.flush()
    if kind == "work":
        work = Work(label="Durable result", agent_id=agent.id, status=WorkStatus.ERROR,
                    attempt_count=1, last_error="Preserved error")
        db.add(work)
        await db.flush()
        db.add(WorkAttempt(work_id=work.id, attempt_number=1, phase="DISPATCH", status="ERROR",
                           worker_id="crashed", lease_token=uuid4()))
        link = ConversationWorkLink(round_id=round_.id, work_id=work.id, action_key="crash",
                                    notification_work_attempt_count=1)
        deliver = deliver_work_notification
        claim = claim_next_work_notification
    else:
        definition = ProcessDefinition(agent_id=agent.id, service_id=connection.service_id,
                                       engine_process_id=uuid4().hex, label="Durable result")
        db.add(definition)
        await db.flush()
        work = ProcessRun(process_id=definition.id, launcher_agent_id=agent.id, engine_code="test",
                          correlation_id=uuid4().hex, callback_token="test", status="error",
                          input={}, engine_metadata={}, error_message="Preserved error")
        db.add(work)
        await db.flush()
        link = ConversationProcessLink(round_id=round_.id, process_run_id=work.id, action_key="crash")
        deliver = deliver_process_notification
        claim = claim_next_process_notification
    link.notification_state = "SENDING"
    link.notification_lease_token = uuid4()
    link.notification_lease_expires_at = datetime.now(timezone.utc) + timedelta(minutes=1)
    link.notification_attempt_count = 1
    db.add(link)
    await db.commit()
    link_id = link.id
    sent = []

    async def remote_send(destination, text, **_dispatch_options):
        sent.append((destination, text))
        return SimpleNamespace(id="remote-receipt")

    monkeypatch.setattr(messenger_package, "get_messenger", AsyncMock(return_value=SimpleNamespace(send_to_room=remote_send)))
    commit = db.commit

    async def failing_commit():
        if sent:
            raise ConnectionError("Connection lost before local receipt commit")
        await commit()

    with monkeypatch.context() as patch:
        patch.setattr(db, "commit", failing_commit)
        with pytest.raises(ConnectionError, match="local receipt"):
            await deliver(link_id)
    await db.rollback()
    # A new worker finds only the durable SENDING lease, not the returned remote receipt.
    await db.execute(update(type(link)).where(type(link).id == link_id).values(
        notification_lease_expires_at=datetime.now(timezone.utc) - timedelta(seconds=1),
    ))
    await db.commit()
    assert await claim() is None
    stored = await db.get(type(link), link_id, populate_existing=True)
    assert stored.notification_state == "UNKNOWN"
    assert stored.notification_message_id is None
    await deliver(link_id)
    assert await claim() is None
    assert len(sent) == 1
