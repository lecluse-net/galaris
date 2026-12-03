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
from app.conversation import task_projection
from app.conversation import work_projection
from app.conversation.contracts import ConversationOutcome
from app.conversation.document_metadata import ConversationDocumentMetadata
from app.conversation.task_objective import PreparedTaskFields
from app.conversation.models import (
    ConversationProcessLink,
    ConversationRound,
    ConversationRoundAttempt,
    ConversationRoundMessage,
    ConversationTaskLink,
)
from app.conversation.service import (
    admit_message,
    build_turn,
    claim_next_process_notification,
    claim_next_task_notification,
    claim_next_round,
    claim_next_round_notification,
    complete_round,
    deliver_process_notification,
    deliver_round_notification,
    deliver_task_notification,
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
    TASK_REQUESTED_METADATA_KEY,
    TASK_REASONING_EFFORT_METADATA_KEY,
    Interaction,
    Message,
    MessengerUser,
    Room,
    message_sent,
)
from app.process.models import ProcessDefinition, ProcessRun
from app.task.models import Task, TaskAttempt, TaskAttemptStatus, TaskStatus
from app.task import parse_working_set
from app.topic import Topic
from app.services.models import Service
from tests.conftest import chat_completions_sse, responses_sse  # noqa: F401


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
async def test_amendment_after_concurrent_update_keeps_one_task(db, monkeypatch, change):
    from app.conversation.mcp import task_submit
    from app.conversation import mcp
    from app.conversation.contracts import ConversationTurn
    from app.task.working_set import upsert_working_resource
    from app.task.models import TaskAmendment
    from app.services import McpToolContext

    agent, connection, room = await _scope(db)
    task = Task(label="Report", objective="<p>Prepare the report.</p>",
                status=TaskStatus.CREATE, agent_id=agent.id,
                messenger_connection_id=connection.id, message_group_id=str(room.id))
    db.add(task)
    await db.commit()
    revision = task.revision
    snapshot = await conversation_service.linked_work_snapshot(room.id)
    assert snapshot[0]["task_id"] == str(task.id)
    turn = ConversationTurn(room_id=room.id, round_id=uuid4(), agent_id=agent.id,
        language="fr", objective="Ajoute un PDF au rapport", messages=(),
        messaging_context={"connection_id": connection.id, "room_id": str(room.id)},
        linked_work=snapshot)
    if change == "resource":
        await upsert_working_resource(task.id, WorkingResource(
            resource_type="artifact", role="source", reference="https://example.test/source"))
    elif change == "checkpoint":
        task.data = {"_agent_run_checkpoint": {"driver_code": "internal",
            "runtime_run_id": "synthetic-run", "status": "interrupted",
            "data": {"version": 4, "resume_safe": True, "receipt": "confirmed"}}}
    elif change == "objective":
        task.objective = "<p>Prepare a different report.</p>"
    else:
        task.status = TaskStatus.SUCCESS
    await db.commit()
    assert task.revision > revision
    create = AsyncMock(return_value={"created": True})
    monkeypatch.setattr(mcp, "_create_conversation_task", create)
    monkeypatch.setattr("app.task.scheduler.wake", lambda *_: None)
    ctx = McpToolContext(agent_id=agent.id, runtime="internal", resources={"conversation_turn": turn})
    result = await task_submit(ctx, objective="Ajouter une version PDF.",
        disposition="AMEND_QUEUED", target_task_id=str(task.id), expected_revision=revision)

    create.assert_not_awaited()
    assert result["created"] is False
    if change in {"resource", "checkpoint"}:
        assert result["amended"] is True
        assert "Ajouter une version PDF." in task.objective
        # Redelivery of the same action uses its receipt even with the old revision.
        again = await task_submit(ctx, objective="Ajouter une version PDF.",
            disposition="AMEND_QUEUED", target_task_id=str(task.id), expected_revision=revision)
        assert again["amended"] is False
        assert len(list(await db.scalars(select(TaskAmendment).where(TaskAmendment.task_id == task.id)))) == 1
        if change == "checkpoint":
            assert task.data["_agent_run_checkpoint"]["data"]["receipt"] == "confirmed"
        else:
            assert parse_working_set(task).active()[0].reference == "https://example.test/source"
    else:
        assert result["amended"] is False
        assert result["conflict"] == "amendment_revision_changed"
        assert "Ajouter une version PDF." not in task.objective
        if change == "objective":
            # A fresh decision against the returned revision must not become stuck
            # just because resource registration progressed once more meanwhile.
            reviewed_revision = result["revision"]
            await upsert_working_resource(task.id, WorkingResource(
                resource_type="artifact", role="source", reference="https://example.test/reviewed"))
            await db.commit()
            reconsidered = await task_submit(ctx, objective="Ajouter une version PDF.",
                disposition="AMEND_QUEUED", target_task_id=str(task.id), expected_revision=reviewed_revision)
            assert reconsidered["amended"] is True
            assert "different report" in task.objective
            assert "Ajouter une version PDF." in task.objective
            create.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("blocker", ["missing", "incomplete", "terminal", "failed", "plan", "remote_checkpoint", "starting"])
async def test_failed_amendment_preserves_target_and_explicit_new_work_is_idempotent(db, monkeypatch, blocker):
    from app.conversation import mcp
    from app.services import McpToolContext

    agent, connection, room = await _scope(db)
    document = f"document://{uuid4()}"
    original = Task(
        label="Rapport existant", objective=f"<p>Ajouter un graphique au rapport {document}.</p>",
        agent_id=agent.id, messenger_connection_id=connection.id,
        message_group_id=str(room.id),
        status=(TaskStatus.SUCCESS if blocker == "terminal" else
                TaskStatus.ERROR if blocker == "failed" else TaskStatus.PLAN),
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
    generate = AsyncMock(return_value=PreparedTaskFields("Rapport", f"<p>{request} Préserver le contenu existant.</p>", 0.0))
    cancel = MagicMock()
    monkeypatch.setattr("app.task.scheduler.cancel", cancel)
    monkeypatch.setattr(mcp, "generate_task_fields", generate)
    monkeypatch.setattr("app.task.task_service.publish_created", AsyncMock())
    monkeypatch.setattr("app.task.runner.go_next", lambda *_: None)
    ctx = McpToolContext(agent_id=agent.id, runtime="internal", resources={"conversation_turn": turn})

    result = await mcp.task_submit(
        ctx, objective="Ajouter une synthèse.", disposition="AMEND_CURRENT",
        target_task_id=str(uuid4() if blocker == "missing" else original.id),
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
    assert len(list(await db.scalars(select(Task).where(Task.agent_id == agent.id)))) == 1

    created = await mcp.task_submit(
        ctx, objective=request, disposition="CREATE_NEW",
    )
    repeated = await mcp.task_submit(
        ctx, objective=request, disposition="CREATE_NEW",
    )
    assert created["created"] is True and repeated["created"] is False
    assert created["resource_uri"] == repeated["resource_uri"]
    generate.assert_awaited_once()
    assert len(list(await db.scalars(select(Task).where(Task.agent_id == agent.id)))) == 2
    await db.refresh(original)
    assert (original.revision, original.status, original.objective, original.plan, original.lease_token, original.data) == original_state
    cancel.assert_not_called()
    assert (original.last_error, original.execution_result, original.attempt_count) == original_failure
    successor = await db.scalar(select(Task).where(Task.agent_id == agent.id, Task.id != original.id))
    assert successor.status == TaskStatus.CREATE and successor.lease_token is None
    assert document in successor.objective


@pytest.mark.asyncio
async def test_voice_amendment_refusal_leaves_remote_work_running_and_new_task_queued(db, monkeypatch):
    from app.agent import submit_realtime_task
    from app.task import scheduler

    agent, connection, room = await _scope(db)
    document = f"document://{uuid4()}"
    original = Task(label="Chart", objective=f"<p>Add a chart to {document}.</p>",
        status=TaskStatus.EXEC, agent_id=agent.id, message_group_id=str(room.id),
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
    refused = await submit_realtime_task(**args, disposition="AMEND_CURRENT",
        target_task_id=original.id, expected_revision=original.revision)
    assert refused["action"] == "CONFLICT" and not refused["created"]
    assert len(list(await db.scalars(select(Task).where(Task.agent_id == agent.id)))) == 1
    created = await submit_realtime_task(**args, disposition="CREATE_NEW")
    assert created["created"]
    successor = await db.scalar(select(Task).where(Task.agent_id == agent.id, Task.id != original.id))
    assert successor.status == TaskStatus.CREATE and successor.lease_token is None
    # Exercise the real external driver's concurrency ceiling with the existing live lease.
    assert await scheduler._claim_locked_task(db, task_id=successor.id, status=successor.status,
        agent_id=agent.id, priority=0, now=datetime.now(timezone.utc)) is None
    await db.refresh(original)
    assert original.status == TaskStatus.EXEC
    assert (original.revision, original.objective, original.lease_token, original.data) == original_state
    cancel.assert_not_called()


@pytest.mark.asyncio
@pytest.mark.parametrize("transport", ["text", "voice"])
async def test_explicit_replacement_admits_one_waiting_successor_and_keeps_independent_work(db, monkeypatch, transport):
    from app.conversation import mcp
    from app.agent import submit_realtime_task
    from app.task import reconcile_replacements
    from app.services import McpToolContext

    agent, connection, room = await _scope(db)
    original = Task(label="Initial", objective="<p>Ancien rapport.</p>", status=TaskStatus.CREATE,
        agent_id=agent.id, messenger_connection_id=connection.id if transport == "text" else None,
        message_group_id=str(room.id) if transport == "text" else room.external_id)
    independent = Task(label="Independent", status=TaskStatus.CREATE, agent_id=agent.id)
    db.add_all([original, independent])
    message = await _message(db, connection, room, 1, "Remplace ce travail par un bilan corrigé.")
    await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("replace-worker")
    turn = await build_turn(round_.id, lease_token=round_.lease_token)
    await db.commit()
    revision = original.revision
    original_id = original.id
    monkeypatch.setattr(mcp, "generate_task_fields", AsyncMock(return_value=PreparedTaskFields(
        "Bilan corrigé", "<p>Préparer le bilan corrigé.</p>", 0.0)))
    monkeypatch.setattr("app.task.task_service.publish_created", AsyncMock())
    monkeypatch.setattr("app.task.runner.go_next", lambda *_, **__: None)
    monkeypatch.setattr("app.task.scheduler.wake", lambda *_, **__: None)
    ctx = McpToolContext(agent_id=agent.id, runtime="internal", resources={"conversation_turn": turn})
    async def submit():
        if transport == "text":
            return await mcp.task_submit(ctx, disposition="REPLACE",
                objective="Préparer le bilan corrigé.", target_task_id=str(original_id), expected_revision=revision)
        return await submit_realtime_task(agent_id=agent.id, disposition="REPLACE",
            objective="Préparer le bilan corrigé.", label="Bilan", conversation_id=room.external_id,
            transport_kind="test", language="fr", target_task_id=original_id, expected_revision=revision)
    first, repeated = await submit(), await submit()
    assert first["created"] is True and repeated["created"] is False
    assert first["action"] == "REPLACE"
    assert first["replacement"]["state"] == "pending"
    tasks = list(await db.scalars(select(Task).where(Task.agent_id == agent.id)))
    assert len(tasks) == 3
    successor = next(item for item in tasks if item.source_task_id == original.id)
    assert successor.paused and successor.status == TaskStatus.CREATE
    assert original.status == TaskStatus.ERROR
    assert independent.status == TaskStatus.CREATE and not independent.paused
    await reconcile_replacements()
    await db.refresh(successor)
    assert not successor.paused
    assert successor.data["_replacement"]["state"] == "confirmed"


@pytest.mark.asyncio
@pytest.mark.parametrize("origin", ["text", "voice"])
@pytest.mark.parametrize("target_kind", ["document", "folder"])
async def test_continuation_admission_preserves_resolved_writes_in_child_scope(committed_database, monkeypatch, origin, target_kind):
    from app.agent import AgentRunContext, EffectDescriptorV1, parse_scope
    from app.conversation import ConversationTurn, mcp, task_objective
    from app.task import TaskCreate, task_service
    from app.task.agent_adapter import SqlAlchemyAgentTaskAdapter
    from app.agent import AgentManagementScope
    from app.document import document_tags
    from app.document.schemas import DocumentTagWrite
    from app.document.tests.test_sharing_inheritance import document, rule
    from core.user import UserModel

    ledger, unrelated = f"document://{uuid4()}", f"document://{uuid4()}"
    request = ("Update the obsolete documents in the same synthetic folder."
        if target_kind == "folder" else "Continue the next synthetic batch using the same tracking document.")
    quote = f"Tracking document: {ledger}"
    monkeypatch.setattr(task_objective, "llm_service", SimpleNamespace(
        get_profile_llm=AsyncMock(return_value=SimpleNamespace(id=42))))
    monkeypatch.setattr(task_objective.params_service, "get_or_default", AsyncMock(return_value="Prepare the task."))

    async def infer(**kwargs):
        output = task_objective._GeneratedTaskFields.model_validate({
            "label": "Next batch", "objective": f"<p>Update {ledger}; leave {unrelated} untouched.</p>",
            "write_targets": [{"target": ledger, "request_quote": request,
                "context_quote": f"The selected working folder is {ledger}" if target_kind == "folder" else quote}],
        })
        return SimpleNamespace(output=kwargs["output_validator"](output), cost=0.0)

    monkeypatch.setattr(task_objective, "run_structured", infer)
    monkeypatch.setattr(task_service, "publish_created", AsyncMock())
    monkeypatch.setattr("app.task.runner.go_next", lambda *_: None)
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
        monkeypatch.setattr(task_objective, "build_agent_run_context", AsyncMock(return_value=AgentRunContext(
            continuity_context=f"{quote}\nUnrelated resource: {unrelated}",
        )))
        round_ = ConversationRound(room_id=room.id, status="RUNNING", language="en")
        db.add(round_)
        await db.flush()
        turn = ConversationTurn(room_id=room.id, round_id=round_.id, agent_id=agent.id, language="en",
            objective=request, source_request=request, messages=(), origin=origin,
            messaging_context={"connection_id": connection.id, "room_id": str(room.id), "platform": "internal"})
        result = await mcp._create_conversation_task(turn, clean_label="Batch", clean_objective=request,
            normalized_effort="high", action_key="synthetic-continuation", requested_disposition="CREATE_NEW")
        repeated = await mcp._create_conversation_task(turn, clean_label="Batch", clean_objective=request,
            normalized_effort="high", action_key="synthetic-continuation", requested_disposition="CREATE_NEW")
        assert repeated["id"] == result["id"] and repeated["created"] is False
        root = await db.get(Task, UUID(result["id"]))
        scope = parse_scope(root.data)
        assert scope.requirements[0].source_reference == f"galaris://{origin}/{round_.id}"
        assert root.data["_resolved_write_targets"][0]["request_quote"] == request
        assert root.data["_resolved_write_targets"][0]["context_quote"] == (ledger if target_kind == "folder" else quote)
        child = await task_service.create(TaskCreate(parent_id=root.id, agent_id=agent.id, label="Inventory",
            objective="<p>Record the inventory.</p>", data={"_resolved_write_targets": [{"target": unrelated}]}))
        assert parse_scope(child.data) == scope
        child_id, agent_id = child.id, agent.id
    adapter = SqlAlchemyAgentTaskAdapter()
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
        from app.agent.task_port import task_port
        from app.task.tests.test_execution_scope import _native_creation_server

        monkeypatch.setattr(task_port, "record_scope_preflight", adapter.record_scope_preflight)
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
async def test_internal_messenger_turn_exposes_background_task_admission(
    inference_db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
    provider_outcome: str,
    responses_sse,
) -> None:
    from app.llm import LlmProfile
    from app.llm.provider_errors import ProviderHTTPError
    from app.llm.provider_models import LLM, LLMProvider
    from app.task import runner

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
        [tool] = body["tools"]
        assert tool["type"] == "function"
        assert body["tool_choice"] == {"type": "function", "name": tool["name"]}
        assert body["stream"] is True
        if provider_outcome == "unavailable":
            return httpx.Response(503, json={"error": {"message": "Provider unavailable"}})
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
    assert turn.admit_background_task is not None
    assert turn.linked_work == ()
    assert turn.pending_interactions == ()

    if provider_outcome != "success":
        error_type = ProviderHTTPError if provider_outcome == "unavailable" else ValueError
        error_text = "HTTP 503" if provider_outcome == "unavailable" else "valid output within the admitted limits"
        with pytest.raises(error_type, match=error_text):
            await turn.admit_background_task(turn.objective)
        assert len(requests) == (1 if provider_outcome == "unavailable" else 3)
        assert await db.scalar(select(ConversationTaskLink).where(ConversationTaskLink.round_id == round_.id)) is None
        assert await db.scalar(select(Task).where(Task.agent_id == agent.id)) is None
        assert wakeups == []
        return

    created = await turn.admit_background_task(turn.objective)
    repeated = await turn.admit_background_task(turn.objective)
    assert created["created"] is True
    assert repeated["created"] is False
    assert len(requests) == 2
    task_link = await db.scalar(select(ConversationTaskLink).where(ConversationTaskLink.round_id == round_.id))
    assert task_link is not None
    task = await db.get(Task, task_link.task_id)
    assert task is not None
    from core.util import visible_text

    assert source_request in visible_text(task.objective)
    assert visible_text(objective) in visible_text(task.objective)
    assert "&lt; 7 &amp;" in task.objective
    assert task.messages is None
    assert task.data["objective_is_standalone"] is True
    assert source_request in visible_text(task.data["_original_demand"])
    assert task.label == "Catalogue fictif"
    assert task.status == TaskStatus.CREATE
    assert wakeups == [task.id]
    calls = list((await db.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_.id))).all())
    assert len(calls) == 2
    assert all(call.status == "completed" for call in calls)


@pytest.mark.asyncio
@pytest.mark.parametrize(("engine", "restart", "fallback"), [
    ("sdk", False, False), ("responses", False, False), ("chat", False, False),
    ("responses", True, False), ("chat", True, False), ("responses", True, True), ("chat", False, True),
    ("openai", True, False),
    pytest.param("chat", "enrolled", True, id="chat-fallback-enrolled-before-dispatch"),
])
async def test_chat_rust_streams_and_closes_a_superseded_request(
    inference_db: AsyncSession, monkeypatch: pytest.MonkeyPatch, unused_tcp_port: int,
    responses_sse, chat_completions_sse, engine: str, restart: bool | str, fallback: bool,
) -> None:
    from aiohttp import web

    from app.agent import DispatchDecision, DispatchResult
    from app.agent.contracts import ConversationWorkAnalysis
    from app.chat.tests.test_native_facade import _scope as chat_scope
    from app.conversation import control_round, controller, facade, scheduler
    from app.harness import conversation as harness, rust_reply
    from app.llm import LlmProfile, legacy_protocol_decoder
    from app.harness.contracts import RUST_HARNESS_CODE
    from app.llm.models import LLMInference
    from app.llm.provider_models import LLM, LLMProvider
    from app.messenger import create_internal_room, inbound, native_facade
    from app.messenger.events import Signal
    from app.messenger.service import handle_incoming
    from core import settings
    from core.util import get_encryption_service

    db = inference_db
    native, chat = engine != "sdk", engine == "chat"
    agent, owner, _ = await chat_scope(db)
    provider_code = "openai-api" if engine == "openai" else "deepseek" if chat else "openrouter"
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == provider_code))
    if provider is None:
        provider = LLMProvider(name="Synthetic provider", catalog_code=provider_code)
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    llm = LLM(code=f"rust-chat-{uuid4()}", label="Synthetic model",
              llm_name="gpt-5.4" if engine == "openai" else "deepseek-chat" if chat else "deepseek/deepseek-chat",
              provider=provider, cost_per_input_token=1, cost_per_output_token=2)
    db.add(llm)
    await db.flush()
    profile = LlmProfile(label="Rust Chat", text_low_llm_id=llm.id)
    db.add(profile)
    await db.flush()
    agent.profile_id = profile.id
    agent.agent_driver = RUST_HARNESS_CODE
    backup_id = None
    backup_profile_id = None
    if fallback:
        backup_code = "openrouter" if chat else "deepseek"
        backup = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == backup_code))
        if backup is None:
            backup = LLMProvider(name="Synthetic backup provider", catalog_code=backup_code)
            db.add(backup)
        backup.base_url = provider.base_url
        backup.api_key = get_encryption_service().encrypt("synthetic-backup-key")
        backup.is_active = True
        backup_model = LLM(code=f"rust-backup-{uuid4()}", label="Synthetic fallback model",
            llm_name="deepseek/deepseek-chat" if chat else "deepseek-chat", provider=backup,
            cost_per_input_token=1, cost_per_output_token=2)
        db.add(backup_model)
        await db.flush()
        backup_profile = LlmProfile(label="Synthetic fallback profile", text_low_llm_id=backup_model.id)
        db.add(backup_profile)
        await db.flush()
        backup_id, backup_profile_id = backup_model.id, backup_profile.id
        agent.fallback_profile_id = backup_profile_id
    agent_id, owner_id, llm_id = agent.id, owner.id, llm.id
    await db.commit()
    room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
    assert room is not None
    room_id = room.id

    monkeypatch.setattr(settings, "APP_ENV", "dev")
    signal = Signal("synthetic-rust-chat")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
    monkeypatch.setattr(harness, "dispatch_conversation", AsyncMock(return_value=DispatchResult(
        prompt="Synthetic routing", decision=DispatchDecision(route="EXEC"),
    )))
    monkeypatch.setattr(harness, "analyze_conversation_work", AsyncMock(return_value=ConversationWorkAnalysis()))
    if native:
        monkeypatch.setattr(harness, "create_agent", AsyncMock(side_effect=AssertionError("The reply must run in Rust.")))
        monkeypatch.setattr(legacy_protocol_decoder, "decode_protocol",
                            AsyncMock(side_effect=AssertionError("The relay must decode the reply in Rust.")))

    async def python_http(_transport, request):
        assert request.method == "GET", "The Rust pilot must make the Responses POST."
        return httpx.Response(200, json={"data": []})

    monkeypatch.setattr(httpx.AsyncHTTPTransport, "handle_async_request", python_http)
    monkeypatch.setattr(httpx2.AsyncHTTPTransport, "handle_async_request", python_http)
    first_reply, draft = "Première réponse synthétique.", "Ébauche à interrompre."
    reasoning = "Vérifier le contexte synthétique."
    first_progress, draft_progress, finish, disconnected = (asyncio.Event() for _ in range(4))
    durable = asyncio.Event()
    if restart == "enrolled":
        from app.conversation.checkpoint_journal import RoundCheckpointWriter

        save = RoundCheckpointWriter.save

        async def hold_before_dispatch(self, checkpoint):
            await save(self, checkpoint)
            profile_slot = checkpoint.data["rust_reply"]["profile_slot"]
            if profile_slot["failed_primary_id"] is not None and not durable.is_set():
                durable.set()
                await asyncio.Future()

        monkeypatch.setattr(RoundCheckpointWriter, "save", hold_before_dispatch)
    elif restart:
        relay = rust_reply.relay_native_turn

        async def hold_after_commit(*args, **kwargs):
            result = await relay(*args, **kwargs)
            if not durable.is_set():
                durable.set()
                await asyncio.Future()
            return result

        monkeypatch.setattr(rust_reply, "relay_native_turn", hold_after_commit)
    runtime_events = []

    async def publish(_room_id, event):
        assert _room_id == room_id
        runtime_events.append(event)
        if event.message is not None and event.message.type == "text":
            for value, progress in ((first_reply, first_progress), (draft, draft_progress)):
                if value in event.message.content:
                    progress.set()

    monkeypatch.setattr(facade, "publish_runtime_event", publish)
    requests = []
    routes = []

    async def respond(request):
        body = await request.json()
        assert body["stream"] is True
        if native:
            assert not body.get("tools")
        if engine == "openai":
            assert body["include"] == ["reasoning.encrypted_content"] and body["store"] is False
        auth = request.headers.get("Authorization")
        routes.append(auth)
        if fallback and len(routes) == 1:
            assert auth == "Bearer synthetic-key"
            return web.json_response({"error": {"message": "Synthetic unavailability"}}, status=503)
        assert auth == ("Bearer synthetic-backup-key" if fallback and not requests else "Bearer synthetic-key")
        requests.append(body)
        initial = len(requests) == 1
        text = first_reply if initial else draft
        completed = {
            "id": f"resp-{len(requests)}", "object": "response", "created_at": 1,
            "model": body["model"], "status": "completed",
            "output": [{
                "id": "answer", "type": "message", "role": "assistant", "status": "completed",
                "content": [{"type": "output_text", "text": text, "annotations": []}],
            }],
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        }
        if native and not chat:
            completed["output"].insert(0, {"type": "reasoning", "id": "thought", "status": "completed", "summary": [
                {"type": "summary_text", "text": reasoning},
            ]})
        response = web.StreamResponse(headers={"Content-Type": "text/event-stream; charset=utf-8"})
        await response.prepare(request)
        if chat:
            head = chat_completions_sse(body["model"], text=text, terminal=False, reasoning=reasoning)
            await response.write(head.encode())
            if initial:
                await finish.wait()
                wire = chat_completions_sse(body["model"], text=text, reasoning=reasoning)
                await response.write(wire.removeprefix(head).encode())
            else:
                try:
                    await asyncio.Future()
                finally:
                    disconnected.set()
            return response
        for event in responses_sse(completed).strip().split("\n\n"):
            payload = json.loads(event.removeprefix("data: "))
            event_name = payload["type"]
            lines = json.dumps(payload, ensure_ascii=False, indent=2).splitlines()
            frame = "\r\n".join([f"event: {event_name}", *(f"data: {line}" for line in lines)])
            await response.write((frame + "\r\n\r\n").encode())
            if event_name == "response.output_text.delta":
                if initial:
                    await finish.wait()
                else:
                    try:
                        await asyncio.Future()
                    finally:
                        disconnected.set()
        return response

    async def post(text: str, *, reply_only: bool = native) -> None:
        async with get_db_session():
            saved = await native_facade.publish_internal_message(
                user_id=owner_id, room_id=room_id, client_message_id=uuid4(), text=text,
                release_request_transaction=True,
            )
            assert saved is not None
        if reply_only:
            async with get_db_session() as observer:
                round_ = await observer.scalar(select(ConversationRound).where(
                    ConversationRound.room_id == room_id, ConversationRound.status.in_(("OPEN", "FROZEN")),
                ).order_by(ConversationRound.created_at.desc()).limit(1))
                assert round_ is not None
                await control_round(room_id, round_.id, "respond", expected_attempt=round_.attempt_count)

    async def run_round() -> tuple[UUID, asyncio.Task[None]]:
        async with get_db_session():
            claimed = await claim_next_round("rust-chat-worker")
            assert claimed is not None and claimed.lease_token is not None
            return claimed.id, asyncio.create_task(scheduler._execute(claimed.id, claimed.lease_token))

    server = web.Application()
    server.router.add_post("/v1/chat/completions" if chat else "/v1/responses", respond)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    work = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        first_prompt = "Mémorise le nom inventé Zéphyr."
        async with asyncio.timeout(15):
            await post(first_prompt)
            first_round, work = await run_round()
            if restart == "enrolled":
                await durable.wait()
                assert routes == ["Bearer synthetic-key"]
                work.cancel()
                await asyncio.gather(work, return_exceptions=True)
                assert work.cancelled()
                recovered, work = await run_round()
                assert recovered == first_round
            progress = asyncio.create_task(first_progress.wait())
            try:
                await asyncio.wait({work, progress}, return_when=asyncio.FIRST_COMPLETED)
                if work.done() and not first_progress.is_set():
                    await work
                    async with get_db_session() as observer:
                        failed = await observer.get(ConversationRound, first_round)
                        pytest.fail(f"The reply stopped before opening a stream: {failed.last_error if failed else None}")
            finally:
                progress.cancel()
                await asyncio.gather(progress, return_exceptions=True)
            assert not work.done()
            finish.set()
            if restart is True:
                await durable.wait()
                work.cancel()
                await asyncio.gather(work, return_exceptions=True)
                if not work.cancelled():
                    work.result()
                assert work.cancelled()
                recovered, work = await run_round()
                assert recovered == first_round
            await work

            next_prompt = "Rappelle le nom."
            await post(next_prompt)
            interrupted_round, work = await run_round()
            await draft_progress.wait()
            await post("Réponds avec la couleur inventée à la place.", reply_only=False)
            await work
            await disconnected.wait()
        assert len(requests) == 2
        assert routes == (["Bearer synthetic-key", "Bearer synthetic-backup-key", "Bearer synthetic-key"]
                          if fallback else ["Bearer synthetic-key"] * 2)
        assert all(text in json.dumps(requests[1]["messages" if chat else "input"], ensure_ascii=False)
                   for text in (first_prompt, first_reply, next_prompt))
        async with get_db_session() as observer:
            succeeded = await observer.get(ConversationRound, first_round)
            superseded = await observer.get(ConversationRound, interrupted_round)
            assert succeeded is not None and succeeded.status == "SUCCEEDED"
            assert superseded is not None and superseded.status == "SUPERSEDED"
            messages = list(await observer.scalars(select(Message).where(
                Message.messenger_room_id == room_id, Message.direction == "outbound",
            )))
            assert [message.text for message in messages] == [first_reply]
            model_ids = [llm_id] if backup_id is None else [llm_id, backup_id]
            calls = list(await observer.scalars(select(LLMCall).where(
                LLMCall.llm_id.in_(model_ids), LLMCall.purpose == "conversation.text",
            )))
            ledger = {call.conversation_round_id: call for call in calls if call.status != "error"}
            assert ledger[first_round].status == "completed" and ledger[first_round].total_tokens == 15
            assert ledger[interrupted_round].status == "cancelled"
            if fallback:
                [failed] = [call for call in calls if call.status == "error"]
                successful = ledger[first_round]
                assert failed.conversation_round_id == first_round and failed.llm_id == llm_id
                assert successful.llm_id == backup_id and successful.fallback_from_llm_id == llm_id
                assert successful.fallback_profile_id == backup_profile_id and "503" in successful.fallback_reason
                assert set(succeeded.execution_result["metadata"]["llm_call_ids"]) == {str(failed.id), str(successful.id)}
            admitted = list(await observer.scalars(select(LLMInference).where(
                LLMInference.request["purpose"].astext == "conversation.text",
            )))
            assert len(admitted) == 2 + int(fallback) and all(item.request["rust_transport"] for item in admitted)
            if native:
                assert succeeded.execution_result["metadata"]["inference_backend"] == "rust_conversation_reply"
                assert all(item.request["rust_chat_stream"] is chat for item in admitted)
                assert any(event.message is not None and event.message.tool_name == "thinking"
                           and event.message.content == reasoning for event in runtime_events)
                assert any(message["tool_name"] == "thinking" and message["content"] == reasoning
                           for message in succeeded.execution_result["messages"])
        terminal = [(event.round_id, event.success) for event in runtime_events if event.kind == "finished"]
        if restart:
            assert (first_round, True) in terminal and terminal.count((first_round, True)) == 1
            assert terminal[-1] == (interrupted_round, False)
        else:
            assert terminal == [(first_round, True), (interrupted_round, False)]
    finally:
        finish.set()
        if work is not None:
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
        await runner.cleanup()


@pytest.mark.asyncio
@pytest.mark.parametrize(("provider_code", "scenario"), [
    pytest.param(provider, case, id=f"{provider}-{case}")
    for provider in ("openrouter", "deepseek", "openai-api")
    for case in (
        "success", "restart", "restart_journal", "restart_journal_pruned", "restart_partial",
        "restart_completed", "restart_legacy", "revoked", "cancel", "wrong_target",
        "compare", "compare_restart", "compare_revoked", "compare_denied",
        "compare_duplicate", "compare_wrong_target", "compare_missing",
    )
] + [
    pytest.param("openai-api", f"legacy_{case}", id=f"legacy-{case}")
    for case in ("success", "restart", "revoked", "initial_ask", "hidden", "old_checkpoint", "older_attempt", "budget")
])
async def test_chat_rust_read_owns_the_turn_and_reuses_the_receipt(
    inference_db: AsyncSession, monkeypatch: pytest.MonkeyPatch, unused_tcp_port: int,
    responses_sse, chat_completions_sse, scenario: str, provider_code: str,
) -> None:
    from aiohttp import web

    from app.agent import DispatchDecision, DispatchResult
    from app.agent.contracts import AgentRunCheckpoint
    from app.chat.tests.test_native_facade import _scope as chat_scope
    from app.connection.facade import set_connection_function_state
    from app.conversation import controller, facade, scheduler
    from app.conversation.checkpoint_journal import RoundCheckpointWriter, read_checkpoint_payload
    from app.harness import conversation as harness, rust_conversation
    from app.llm import LlmProfile
    from app.harness.contracts import RUST_HARNESS_CODE
    from app.llm.provider_models import LLM, LLMProvider
    from app.messenger import create_internal_room, inbound, native_facade
    from app.messenger.events import Signal
    from app.messenger.service import handle_incoming
    from app.services import sync_integrated_service_connections
    from core import settings
    from core.params import runtime_settings
    from core.util import get_encryption_service

    db = inference_db
    legacy_internal = scenario.startswith("legacy_")
    if legacy_internal:
        scenario = scenario.removeprefix("legacy_")
    stays_legacy = scenario in {"initial_ask", "hidden", "old_checkpoint", "older_attempt", "budget"}
    chat = provider_code == "deepseek"
    agent, owner, _ = await chat_scope(db)
    await sync_integrated_service_connections(agent.id)
    task_connection = await db.scalar(select(Connection).join(Service).where(
        Connection.agent_id == agent.id, Service.code == "task",
    ))
    assert task_connection is not None
    task_connection_id = task_connection.id
    await set_connection_function_state(task_connection_id, "task_get",
                                        "ask" if scenario == "initial_ask" else "enabled", commit=False)
    task_agent = (await chat_scope(db))[0] if scenario == "hidden" else agent
    task = Task(label="Catalogue synthétique", objective="<p>Vérifier le catalogue.</p>",
                agent_id=task_agent.id, status=TaskStatus.SUCCESS)
    comparing = scenario.startswith("compare")
    other_agent = agent
    if scenario in {"compare_denied", "compare_revoked"}:
        other_agent, _, _ = await chat_scope(db)
    other_task = Task(label="Index synthétique", objective="<p>Vérifier l’index.</p>",
                      agent_id=other_agent.id if scenario == "compare_denied" else agent.id, status=TaskStatus.EXEC)
    if comparing:
        db.add(other_task)
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == provider_code))
    if provider is None:
        provider = LLMProvider(name="Synthetic provider", catalog_code=provider_code)
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    llm = LLM(code=f"rust-chat-read-{uuid4()}", label="Synthetic text model",
              llm_name="gpt-5.4" if provider_code == "openai-api" else "deepseek-chat" if chat else "deepseek/deepseek-chat",
              provider=provider, cost_per_input_token=1, cost_per_output_token=2)
    db.add_all([task, llm])
    await db.flush()
    profile = LlmProfile(label="Rust Chat read", text_low_llm_id=llm.id)
    db.add(profile)
    await db.flush()
    agent.profile_id = profile.id
    durable_driver = "internal"
    configured_driver = durable_driver if legacy_internal else RUST_HARNESS_CODE
    agent.agent_driver = configured_driver
    agent_id, owner_id, llm_id = agent.id, owner.id, llm.id
    first_task_id, other_agent_id = task.id, other_agent.id
    task_uri = f"galaris://task/{task.id}"
    other_uri = f"galaris://task/{other_task.id}"
    targets = [task_uri, other_uri] if comparing else [task_uri]
    prompt = f"Compare l’avancement de ces deux tâches :\n{task_uri}\n{other_uri}" if comparing else task_uri
    await db.commit()
    room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
    assert room is not None
    room_id = room.id

    monkeypatch.setattr(settings, "APP_ENV", "prod" if legacy_internal else "dev")
    if scenario == "budget":
        monkeypatch.setattr(runtime_settings, "TASK_AGENT_MAX_REQUESTS", 1)
    signal = Signal("synthetic-rust-chat-read")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
    dispatcher = (AsyncMock(wraps=harness.dispatch_conversation) if legacy_internal else
                  AsyncMock(return_value=DispatchResult(prompt="Synthetic routing", decision=DispatchDecision(route="EXEC"))))
    monkeypatch.setattr(harness, "dispatch_conversation", dispatcher)
    old_mounted = asyncio.Event()
    if legacy_internal:
        async def verify_legacy_mount(*_args, **_kwargs):
            old_mounted.set()
            raise RuntimeError("The original Chat runtime remains selected.")

        monkeypatch.setattr(harness, "build_conversation_toolset", verify_legacy_mount)
    tool = AsyncMock(wraps=rust_conversation.execute_native_mcp_tool)
    monkeypatch.setattr(rust_conversation, "execute_native_mcp_tool", tool)

    async def python_http(_transport, request):
        assert request.method == "GET", "The Rust pilot must make the Responses POST."
        return httpx.Response(200, json={"data": []})

    monkeypatch.setattr(httpx.AsyncHTTPTransport, "handle_async_request", python_http)
    monkeypatch.setattr(httpx2.AsyncHTTPTransport, "handle_async_request", python_http)
    ready_to_answer, visible, disconnected = asyncio.Event(), asyncio.Event(), asyncio.Event()
    bound_native_rounds: set[UUID] = set()
    save = RoundCheckpointWriter.save

    async def save_with_restart(self, checkpoint):
        native = checkpoint.data.get("rust_conversation_read", {})
        if (scenario in {"restart", "restart_legacy", "revoked"} and native.get("phase") == "answering"
                and not ready_to_answer.is_set()):
            ready_to_answer.set()
            await asyncio.Future()
        if (scenario in {"restart_journal", "restart_journal_pruned"}
                and native.get("phase") == "completed" and not ready_to_answer.is_set()):
            ready_to_answer.set()
            await asyncio.Future()
        if scenario == "restart_legacy" and native.get("phase") == "read":
            (receipt,) = native.pop("receipts")
            (native["task_uri"],) = native.pop("task_uris")
            native["call_id"], native["receipt"] = receipt["call_id"], receipt["content"]
        await save(self, checkpoint)
        if legacy_internal and native.get("phase") == "read" and self.round_id not in bound_native_rounds:
            async with get_db_session() as observer:
                row = await observer.get(ConversationRound, self.round_id)
                assert row is not None and row.encrypted_checkpoint is not None
                assert row.driver_code == durable_driver
                payload = await asyncio.to_thread(read_checkpoint_payload, row.encrypted_checkpoint)
                assert payload["driver_code"] == durable_driver and payload["runtime_run_id"] == str(self.round_id)
                assert payload["data"]["rust_conversation_read"]["receipts"][0]["task_uri"] == task_uri
                bound_native_rounds.add(self.round_id)
        if (scenario in {"compare_restart", "compare_revoked"} and native.get("phase") == "read"
                and len(native.get("receipts", [])) == 1 and not ready_to_answer.is_set()):
            ready_to_answer.set()
            await asyncio.Future()
        if scenario == "restart_completed" and native.get("phase") == "completed" and not ready_to_answer.is_set():
            ready_to_answer.set()
            await asyncio.Future()

    monkeypatch.setattr(RoundCheckpointWriter, "save", save_with_restart)
    answer = {
        "compare_denied": "Le catalogue est terminé. L’avancement de l’index est indisponible.",
    }.get(scenario, "Le catalogue est terminé et l’index est en cours." if comparing
          else "Le catalogue synthétique est terminé.")
    events = []

    async def publish(_room_id, event):
        assert _room_id == room_id
        events.append(event)
        if event.message is not None and answer in event.message.content:
            visible.set()

    monkeypatch.setattr(facade, "publish_runtime_event", publish)
    requests = []
    opaque = {"type": "reasoning", "id": "opaque", "summary": [], "encrypted_content": "synthetic-read-state"}

    async def respond(request):
        body = await request.json()
        initial = not requests
        requests.append(body)
        assert request.headers.get("Authorization") == "Bearer synthetic-key" and body["stream"] is True
        if provider_code == "openai-api":
            assert body["include"] == ["reasoning.encrypted_content"] and body["store"] is False
        history = body["messages" if chat else "input"]
        if initial:
            [definition] = [item["function"] if chat else item for item in body["tools"]]
            assert definition["name"] == "task_get"
            if provider_code == "openai-api":
                assert definition["strict"] is False
            assert history[-1]["content"] == prompt
            assert definition["parameters"]["properties"]["task_id"]["enum"] == targets
            called = list(targets)
            if scenario in {"wrong_target", "compare_wrong_target"}:
                called[-1] = f"galaris://task/{uuid4()}"
            if scenario == "compare_duplicate":
                called[-1] = called[0]
            if scenario == "compare_missing":
                called.pop()
            output = [{
                "id": f"tool-item-{index}", "type": "function_call", "name": "task_get",
                "call_id": f"read-call-{index}", "arguments": json.dumps({"task_id": target}), "status": "completed",
            } for index, target in enumerate(called)]
            if provider_code == "openai-api":
                output.insert(0, opaque)
        else:
            assert not body.get("tools")
            call_ids = [f"read-call-{index}" for index in range(len(targets))]
            if chat:
                request_items = history[-len(targets):]
                assistant = history[-len(targets) - 1]
                assert [item["id"] for item in assistant["tool_calls"]] == call_ids
                assert [item["tool_call_id"] for item in request_items] == call_ids
                receipts = [json.loads(item["content"]) for item in request_items]
            else:
                request_items = history[-2 * len(targets):]
                if provider_code == "openai-api":
                    assert history[-2 * len(targets) - 1] == opaque
                assert [item["call_id"] for item in request_items] == call_ids * 2
                receipts = [json.loads(item["output"]) for item in request_items[len(targets):]]
            assert receipts[0]["resource_uri"] == task_uri and receipts[0]["status"] == "SUCCESS"
            if scenario == "compare_denied":
                assert receipts[1] == {"error": "task_unavailable"}
            elif comparing:
                assert receipts[1]["resource_uri"] == other_uri and receipts[1]["status"] == "EXEC"
            output = [{"id": "answer", "type": "message", "role": "assistant", "status": "completed",
                       "content": [{"type": "output_text", "annotations": [], "text": answer}]}]
        if chat:
            pause = not initial and scenario in {"cancel", "restart_partial"}
            wire = chat_completions_sse(
                body["model"], text="" if initial else answer, terminal=not pause,
                tools=[(item["name"], item["call_id"], item["arguments"]) for item in output] if initial else (),
            )
            if not pause:
                return web.Response(text=wire, content_type="text/event-stream")
            partial = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
            await partial.prepare(request)
            await partial.write(wire.encode())
            try:
                await asyncio.Future()
            finally:
                disconnected.set()
            return partial
        stream = responses_sse({
            "id": f"resp-{len(requests)}", "object": "response", "model": body["model"],
            "created_at": 1, "status": "completed", "output": output,
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        }, empty_terminal=initial)
        response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
        await response.prepare(request)
        events_to_send = []
        for frame in stream.strip().split("\n\n"):
            payload = json.loads(frame.removeprefix("data: "))
            if payload["type"] == "response.function_call_arguments.delta":
                args = payload["delta"]
                events_to_send.extend({**payload, "delta": part} for part in (args[:9], args[9:]))
            else:
                events_to_send.append(payload)
        if initial and scenario == "compare":
            # Both calls are open before either one's argument fragments arrive.
            second = next(i for i, payload in enumerate(events_to_send) if (
                payload["type"] == "response.output_item.added" and payload["output_index"] == 1
            ))
            events_to_send.insert(2, events_to_send.pop(second))
        for sequence, payload in enumerate(events_to_send):
            payload["sequence_number"] = sequence
            await response.write(f"data: {json.dumps(payload, ensure_ascii=False)}\n\n".encode())
            if scenario in {"cancel", "restart_partial"} and payload["type"] == "response.output_text.delta":
                try:
                    await asyncio.Future()
                finally:
                    disconnected.set()
        return response

    async def post(text: str) -> None:
        async with get_db_session():
            assert await native_facade.publish_internal_message(
                user_id=owner_id, room_id=room_id, client_message_id=uuid4(), text=text,
                release_request_transaction=True,
            ) is not None

    async def start_round():
        async with get_db_session():
            claimed = await claim_next_round("rust-chat-read-worker")
            assert claimed is not None and claimed.lease_token is not None
            assert claimed.driver_code == durable_driver
            return claimed.id, asyncio.create_task(scheduler._execute(claimed.id, claimed.lease_token))

    server = web.Application()
    server.router.add_post("/v1/chat/completions" if chat else "/v1/responses", respond)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    work = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(18):
            await post(prompt)
            if scenario in {"old_checkpoint", "older_attempt"}:
                # Claim through the normal owner before simulating a previous
                # worker that died without using the Rust reader.
                async with get_db_session():
                    claimed = await claim_next_round("original-legacy-worker")
                    assert claimed is not None and claimed.lease_token is not None
                    prior_id, prior_lease = claimed.id, claimed.lease_token
                if scenario == "old_checkpoint":
                    await RoundCheckpointWriter(prior_id, prior_lease).save(AgentRunCheckpoint(
                        durable_driver, str(prior_id), "running",
                        data={"version": 5, "resume_safe": True, "message_history": [], "effects": []},
                    ))
                async with get_db_session():
                    await conversation_service.interrupt_round(prior_id, lease_token=prior_lease)
            round_id, work = await start_round()
            if scenario.startswith("restart") or scenario in {"revoked", "compare_restart", "compare_revoked"}:
                await (visible if scenario == "restart_partial" else ready_to_answer).wait()
                work.cancel()
                await asyncio.gather(work, return_exceptions=True)
                assert work.cancelled() and len(requests) == (
                    2 if scenario in {"restart_journal", "restart_journal_pruned", "restart_partial",
                                      "restart_completed"} else 1
                )
                tool.assert_awaited_once()
                if scenario == "restart_partial":
                    await disconnected.wait()
                if scenario == "restart_journal_pruned":
                    from sqlalchemy import delete
                    from app.llm.models import LLMCallEvent

                    async with get_db_session() as observer:
                        last_call = await observer.scalar(select(LLMCall.id).where(
                            LLMCall.llm_id == llm_id, LLMCall.conversation_round_id == round_id,
                        ).order_by(LLMCall.started_at.desc()).limit(1))
                        await observer.execute(delete(LLMCallEvent).where(
                            LLMCallEvent.call_id == last_call, LLMCallEvent.payload["kind"].astext == "wire",
                        ))
                if scenario == "revoked":
                    async with get_db_session():
                        await set_connection_function_state(task_connection_id, "task_get", "ask")
                if scenario == "compare_revoked":
                    async with get_db_session() as observer:
                        first_task = await observer.get(Task, first_task_id)
                        assert first_task is not None
                        first_task.agent_id = other_agent_id
                recovered, work = await start_round()
                assert recovered == round_id
            if scenario == "cancel":
                await visible.wait()
                await post("Interromps la réponse et change de sujet.")
            await work
            if scenario == "cancel":
                await disconnected.wait()
        async with get_db_session() as observer:
            saved = await observer.get(ConversationRound, round_id)
            assert saved is not None and saved.driver_code == durable_driver
            configured = await observer.get(Agent, agent_id)
            assert configured is not None and configured.agent_driver == configured_driver
            messages = list(await observer.scalars(select(Message).where(
                Message.messenger_room_id == room_id, Message.direction == "outbound",
            )))
            calls = list(await observer.scalars(select(LLMCall).where(
                LLMCall.llm_id == llm_id, LLMCall.conversation_round_id == round_id,
            ).order_by(LLMCall.started_at)))
            if stays_legacy:
                assert old_mounted.is_set() and not requests and not calls and not messages
                tool.assert_not_called()
                if scenario == "old_checkpoint":
                    assert saved.encrypted_checkpoint is not None
                    payload = await asyncio.to_thread(read_checkpoint_payload, saved.encrypted_checkpoint)
                    assert payload["driver_code"] == "internal" and payload["runtime_run_id"] == str(round_id)
                    assert payload["data"]["message_history"] == [] and "rust_conversation_read" not in payload["data"]
                else:
                    assert saved.encrypted_checkpoint is None
                return
            if legacy_internal:
                assert not old_mounted.is_set()
                dispatcher.assert_awaited_once()
                assert bound_native_rounds == {round_id}
            if scenario in {"wrong_target", "revoked", "compare_revoked",
                            "compare_duplicate", "compare_wrong_target", "compare_missing"}:
                assert tool.await_count == int(scenario in {"revoked", "compare_revoked"})
                assert len(calls) == len(requests) == 1
                assert not messages and not saved.effect_started
                assert saved.last_error
            else:
                assert [call.kwargs["arguments"]["task_id"] for call in tool.await_args_list] == (
                    [task_uri] if scenario == "compare_denied" else targets
                )
                assert len(calls) == len(requests) == 2
                assert calls[0].status == "completed" and calls[0].total_tokens == 15
                assert calls[1].status == ("cancelled" if scenario in {"cancel", "restart_partial"} else "completed")
                if scenario == "cancel":
                    assert saved.status == "SUPERSEDED" and not messages and not saved.effect_started
                elif scenario in {"restart_partial", "restart_journal_pruned"}:
                    assert not messages and not saved.effect_started and saved.last_error
                    assert not any(event.kind == "finished" and event.success for event in events)
                else:
                    assert saved.status == "SUCCEEDED" and saved.delivery_state == "DELIVERED"
                    assert saved.execution_result["metadata"]["inference_backend"] == "rust_conversation_read"
                    assert [message.text for message in messages] == [answer]
                    assert saved.execution_result["usage"]["tool_calls"] == len(targets)
                    assert saved.execution_result["cost"] == pytest.approx(sum(call.cost for call in calls))
                    assert sum(event.kind == "finished" and event.success for event in events) == 1
    finally:
        if work is not None:
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
        await runner.cleanup()


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", [
    "approved", "denied", "restart_after_commit", "tool_error_after_commit", "changed_arguments",
    "corrected_objective", "invalid_objective", "superseded_during_objective",
])
async def test_chat_rust_task_creation_uses_human_approval_and_recovers_the_committed_link(
    inference_db: AsyncSession, monkeypatch: pytest.MonkeyPatch, unused_tcp_port: int, responses_sse,
    scenario: str,
) -> None:
    from aiohttp import web

    from app.chat.tests.test_native_facade import _scope as chat_scope
    from app.connection.facade import set_connection_function_state
    from app.conversation import controller, scheduler, task_objective
    from app.harness import conversation as harness
    from app.llm import LlmProfile
    from app.harness.contracts import RUST_HARNESS_CODE
    from app.llm.provider_models import LLM, LLMProvider
    from app.messenger import create_internal_room, inbound, native_facade
    from app.messenger.events import Signal
    from app.messenger.service import handle_incoming
    from app.services import sync_integrated_service_connections
    from app.services.authorization_models import ActionAuthorization
    from app.services.authorization_notifications import deliver_authorization_notifications
    from app.services.facade import answer_action, wake_authorization_context
    from app.task import runner as task_runner, task_service
    from core import settings
    from core.util import get_encryption_service
    from tests.authorization_fixtures import grant_privileges

    db = inference_db
    agent, owner, other_user = await chat_scope(db)
    await grant_privileges(db, owner.id, "PERMISSION_DECIDE")
    await grant_privileges(db, other_user.id, "PERMISSION_DECIDE")
    await sync_integrated_service_connections(agent.id)
    task_connection = await db.scalar(select(Connection).join(Service).where(
        Connection.agent_id == agent.id, Service.code == "task",
    ))
    assert task_connection is not None
    await set_connection_function_state(task_connection.id, "task_run", "ask", commit=False)
    provider = (await db.scalars(select(LLMProvider).where(LLMProvider.catalog_code == "openrouter"))).one()
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    llm = LLM(code=f"rust-chat-create-{uuid4()}", label="Synthetic text model", llm_name="deepseek/deepseek-chat",
              provider=provider, cost_per_input_token=1, cost_per_output_token=2)
    executor_llm = LLM(code=f"rust-chat-objective-{uuid4()}", label="Synthetic objective model",
                       llm_name="openai/gpt-4o-mini", provider=provider, cost_per_input_token=1, cost_per_output_token=2)
    db.add_all([llm, executor_llm])
    await db.flush()
    profile = LlmProfile(label="Rust Chat create", text_low_llm_id=llm.id, text_standard_llm_id=executor_llm.id)
    db.add(profile)
    await db.flush()
    agent.profile_id = profile.id
    agent.agent_driver = RUST_HARNESS_CODE
    agent_id, owner_id, other_user_id, llm_id = agent.id, owner.id, other_user.id, llm.id
    executor_llm_id = executor_llm.id
    await db.commit()
    room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
    assert room is not None
    room_id = room.id

    monkeypatch.setattr(settings, "APP_ENV", "dev")
    signal = Signal("synthetic-rust-chat-create")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
    dispatch = AsyncMock(side_effect=AssertionError("The exact Rust creation request needs no dispatcher rerun."))
    monkeypatch.setattr(harness, "dispatch_conversation", dispatch)
    monkeypatch.setattr(task_runner, "go_next", lambda *_args, **_kwargs: None)
    after_commit = asyncio.Event()
    committed_ids: list[UUID] = []

    async def publish_created(task):
        committed_ids.append(task.id)
        if scenario == "restart_after_commit":
            after_commit.set()
            await asyncio.Future()
        if scenario == "tool_error_after_commit":
            raise RuntimeError("Synthetic notification failure after Task creation.")

    monkeypatch.setattr(task_service, "publish_created", publish_created)
    target = f"document://{uuid4()}"
    objective = f"Mettre à jour le catalogue du document {target}."
    label = "Catalogue synthétique"
    generate = AsyncMock(side_effect=AssertionError("The Rust pilot must own preparation and validation retries."))
    monkeypatch.setattr(task_objective, "run_structured", generate)

    async def python_http(_transport, request):
        assert request.method == "GET", "The Rust pilot must make both Responses POST requests."
        return httpx.Response(200, json={"data": []})

    monkeypatch.setattr(httpx.AsyncHTTPTransport, "handle_async_request", python_http)
    monkeypatch.setattr(httpx2.AsyncHTTPTransport, "handle_async_request", python_http)
    requests = []
    objective_requests = []
    objective_streaming, objective_disconnected = asyncio.Event(), asyncio.Event()
    prompt = f"Crée une tâche : {objective}"
    arguments = {"objective": f"<p>{objective}</p>", "label": objective}

    async def respond(request):
        body = await request.json()
        requests.append(body)
        assert request.headers.get("Authorization") == "Bearer synthetic-key" and body["stream"] is True
        (tool,) = body["tools"]
        if tool["name"] == "task_run":
            assert body["input"][-1]["content"] == prompt
            assert {name: shape["enum"][0] for name, shape in tool["parameters"]["properties"].items()} == arguments
            model_arguments = {**arguments, "label": "Autre tâche"} if scenario == "changed_arguments" else arguments
            call_id = "creation-call"
        else:
            assert tool["name"] == "task_objective"
            objective_requests.append(body)
            attempt = len(objective_requests)
            assert objective in body["input"][0]["content"]
            if attempt > 1:
                previous = body["input"][-1]
                assert previous["type"] == "function_call_output"
                assert previous["call_id"] == f"objective-{attempt - 1}" and previous["output"]
            supplemental = f"<p>Actualiser les chiffres dans {target}.</p>"
            binding = {"target": target, "request_quote": objective,
                       "context_quote": f"Le document ciblé est {target}."}
            if scenario == "corrected_objective" and attempt == 1:
                supplemental = f"<p>Utiliser document://{uuid4()}.</p>"
            elif scenario == "invalid_objective" or (scenario == "corrected_objective" and attempt == 2):
                binding["request_quote"] = "La demande n’autorise pas ce texte inventé."
            model_arguments = {"label": label, "objective": supplemental, "write_targets": [binding]}
            call_id = f"objective-{attempt}"
        item = {"id": f"item-{call_id}", "type": "function_call", "name": tool["name"], "call_id": call_id,
                "arguments": json.dumps(model_arguments), "status": "completed"}
        wire = responses_sse({
            "id": f"resp-{call_id}", "object": "response", "model": body["model"],
            "created_at": 1, "status": "completed", "output": [item],
            "usage": {"input_tokens": 15, "output_tokens": 10, "total_tokens": 25},
        }, empty_terminal=True)
        if scenario == "superseded_during_objective" and tool["name"] == "task_objective":
            response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
            await response.prepare(request)
            await response.write((wire.split("\n\n", 1)[0] + "\n\n").encode())
            objective_streaming.set()
            try:
                await asyncio.Future()
            finally:
                objective_disconnected.set()
        return web.Response(text=wire, content_type="text/event-stream")

    async def start_round():
        async with get_db_session():
            claimed = await claim_next_round("rust-chat-create-worker")
            assert claimed is not None and claimed.lease_token is not None
            return claimed.id, asyncio.create_task(scheduler._execute(claimed.id, claimed.lease_token))

    server = web.Application()
    server.router.add_post("/v1/responses", respond)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    work = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(25):
            async with get_db_session():
                assert await native_facade.publish_internal_message(
                    user_id=owner_id, room_id=room_id, client_message_id=uuid4(), text=prompt,
                    release_request_transaction=True,
                ) is not None
            round_id, work = await start_round()
            await work
            assert len(requests) == 1
            async with get_db_session() as observer:
                saved = await observer.get(ConversationRound, round_id)
                assert saved is not None and not saved.effect_started
                assert await observer.scalar(select(Task.id).where(Task.agent_id == agent_id)) is None
                approvals = list(await observer.scalars(select(ActionAuthorization).where(
                    ActionAuthorization.agent_id == agent_id, ActionAuthorization.context_key == f"round:{round_id}",
                )))
                if scenario == "changed_arguments":
                    assert not approvals and saved.last_error
                    generate.assert_not_awaited()
                    dispatch.assert_not_awaited()
                    return
                (approval,) = approvals
                assert saved.status == "WAITING_APPROVAL"
                assert approval.status == "pending" and approval.capability_name == "task_run"
                assert saved.execution_result["authorization_requests"] == [str(approval.id)]
                approval_id = approval.id
            await deliver_authorization_notifications()
            async with get_db_session() as observer:
                approval = await observer.get(ActionAuthorization, approval_id)
                assert approval is not None and approval.interaction_id is not None
                assert not await answer_action(approval_id, user_id=other_user_id, approved=True)
                if scenario != "denied":
                    assert await answer_action(approval_id, user_id=owner_id, approved=True)
                else:
                    assert await answer_action(approval_id, user_id=owner_id, approved=False)
            assert await wake_authorization_context(agent_id, f"round:{round_id}")
            resumed_id, work = await start_round()
            assert resumed_id == round_id
            if scenario == "superseded_during_objective":
                await objective_streaming.wait()
                async with get_db_session():
                    assert await native_facade.publish_internal_message(
                        user_id=owner_id, room_id=room_id, client_message_id=uuid4(), text="Changeons de sujet.",
                        release_request_transaction=True,
                    ) is not None
            if scenario == "restart_after_commit":
                await after_commit.wait()
                work.cancel()
                await asyncio.gather(work, return_exceptions=True)
                assert work.cancelled() and len(committed_ids) == 1
                async with get_db_session() as observer:
                    interrupted_approval = await observer.get(ActionAuthorization, approval_id)
                    assert interrupted_approval.status in {"executing", "outcome_unknown"}
                resumed_id, work = await start_round()
                assert resumed_id == round_id
            await work
            if scenario == "superseded_during_objective":
                await objective_disconnected.wait()
        dispatch.assert_not_awaited()
        generate.assert_not_awaited()
        expected_attempts = 0 if scenario == "denied" else 3 if scenario in {"corrected_objective", "invalid_objective"} else 1
        assert len(requests) == 1 + expected_attempts
        assert len(objective_requests) == expected_attempts
        async with get_db_session() as observer:
            saved = await observer.get(ConversationRound, round_id)
            tasks = list(await observer.scalars(select(Task).where(Task.agent_id == agent_id)))
            if scenario in {"invalid_objective", "superseded_during_objective"}:
                assert saved is not None and not saved.effect_started
                assert not tasks and not committed_ids
                assert await observer.scalar(select(ConversationTaskLink.task_id).where(
                    ConversationTaskLink.round_id == round_id,
                )) is None
                if scenario == "superseded_during_objective":
                    assert saved.status == "SUPERSEDED"
                    cancelled_call = await observer.scalar(select(LLMCall).where(
                        LLMCall.llm_id == executor_llm_id, LLMCall.conversation_round_id == round_id,
                    ))
                    assert cancelled_call is not None and cancelled_call.status == "cancelled"
                else:
                    assert saved.last_error
                return
            assert saved is not None and saved.status == "SUCCEEDED" and saved.delivery_state == "DELIVERED"
            delivered = list(await observer.scalars(select(Message).join(
                ConversationRoundMessage, ConversationRoundMessage.message_id == Message.id,
            ).where(ConversationRoundMessage.round_id == round_id, ConversationRoundMessage.role == "output")))
            assert [message.text for message in delivered] == [saved.execution_result["result"]]
            call = (await observer.scalars(select(LLMCall).where(
                LLMCall.llm_id == llm_id, LLMCall.conversation_round_id == round_id,
            ))).one()
            assert call.status == "completed" and call.total_tokens == 25
            assert saved.execution_result["cost"] == pytest.approx(call.cost)
            approval = await observer.get(ActionAuthorization, approval_id)
            if scenario == "denied":
                assert approval.status == "denied" and not tasks and not committed_ids
                assert await observer.scalar(select(ConversationTaskLink.task_id).where(
                    ConversationTaskLink.round_id == round_id,
                )) is None
                generate.assert_not_awaited()
            else:
                (task,) = tasks
                assert committed_ids == [task.id] and task.label == label and saved.effect_started
                assert objective in task.objective
                assert f"Actualiser les chiffres dans {target}" in task.objective
                assert task.data["_resolved_write_targets"] == [{
                    "target": target, "request_quote": objective, "context_quote": target,
                }]
                prep_calls = list(await observer.scalars(select(LLMCall).where(
                    LLMCall.llm_id == executor_llm_id, LLMCall.conversation_round_id == round_id,
                    LLMCall.purpose == "conversation.task_objective",
                )))
                assert len(prep_calls) == expected_attempts and all(row.status == "completed" for row in prep_calls)
                assert task.cost == pytest.approx(sum(row.cost for row in prep_calls))
                assert await observer.scalar(select(ConversationTaskLink.task_id).where(
                    ConversationTaskLink.round_id == round_id,
                )) == task.id
                assert approval.status == "completed"
                assert saved.execution_result["result"].count(label) == 1
                assert saved.execution_result["usage"]["tool_calls"] == 1
    finally:
        if work is not None:
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
        await runner.cleanup()


@pytest.mark.asyncio
@pytest.mark.parametrize(
    ("metadata", "expected_effort"),
    [
        ({TASK_REQUESTED_METADATA_KEY: True}, None),
        (
            {
                TASK_REQUESTED_METADATA_KEY: True,
                TASK_REASONING_EFFORT_METADATA_KEY: "xhigh",
            },
            "xhigh",
        ),
    ],
)
async def test_build_turn_exposes_hidden_task_request_and_optional_reasoning_override(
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

    assert turn.direct_task_requested is True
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
async def test_build_turn_treats_plan_directive_as_a_direct_task(
    db: AsyncSession,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "@plan Analyse le rapport")
    await db.flush()

    assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("plan-worker")
    assert round_ is not None

    turn = await build_turn(round_.id, lease_token=round_.lease_token)

    assert turn.direct_task_requested is True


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
        metadata_={"task_id": str(uuid4())},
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
            "task_id": interaction.metadata_["task_id"],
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
async def test_linked_work_uses_creation_time_for_a_never_updated_task(
    db: AsyncSession,
) -> None:
    agent, _connection, room = await _scope(db)
    historical_round = ConversationRound(
        room_id=room.id,
        language="fr",
        status="SUCCEEDED",
        finished_at=datetime.now(timezone.utc),
    )
    task = Task(
        label="Tâche historique",
        objective="Conserver une tâche qui n'a jamais été modifiée.",
        status=TaskStatus.SUCCESS,
        agent_id=agent.id,
    )
    db.add_all([historical_round, task])
    await db.flush()
    assert task.updated_at is None
    db.add(
        ConversationTaskLink(
            round_id=historical_round.id,
            task_id=task.id,
            action_key=f"task-{uuid4()}",
        )
    )
    await db.flush()

    snapshots = await conversation_service.linked_work_snapshot(room.id)

    assert len(snapshots) == 1
    assert snapshots[0]["task_id"] == str(task.id)
    assert snapshots[0]["created_at"] == task.created_at.astimezone().isoformat(
        timespec="minutes"
    )
    assert snapshots[0]["state_since"] == task.created_at.astimezone().isoformat(
        timespec="minutes"
    )
    assert snapshots[0]["updated_at"] == task.created_at.isoformat()


@pytest.mark.asyncio
async def test_linked_work_includes_voice_task_bound_to_the_canonical_room(
    db: AsyncSession,
) -> None:
    agent, _connection, room = await _scope(db)
    task = Task(
        label="Tâche audio",
        objective="<p>Travail admis pendant l'appel.</p>",
        status=TaskStatus.CREATE,
        agent_id=agent.id,
        message_group_id=str(room.id),
        message_platform="voice:nextcloud_talk",
    )
    db.add(task)
    await db.flush()

    snapshots = await conversation_service.linked_work_snapshot(room.id)

    assert [snapshot["task_id"] for snapshot in snapshots] == [str(task.id)]
    assert snapshots[0]["objective"] == "<p>Travail admis pendant l'appel.</p>"


@pytest.mark.asyncio
async def test_linked_work_filters_and_orders_tasks_by_operational_recency(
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

    tasks = [
        Task(
            label="Running",
            objective="R" * 400,
            status=TaskStatus.EXEC,
            agent_id=agent.id,
            lease_token=uuid4(),
            created_at=now - timedelta(days=4),
            updated_at=now - timedelta(days=3),
        ),
        Task(
            label="Waiting old",
            status=TaskStatus.DISPATCH,
            paused=True,
            data={"pause_reasons": ["await"]},
            agent_id=agent.id,
            created_at=now - timedelta(days=4),
            updated_at=now - timedelta(days=3),
        ),
        Task(
            label="Queued",
            status=TaskStatus.CREATE,
            agent_id=agent.id,
            created_at=now - timedelta(days=5),
        ),
        Task(
            label="Paused recent",
            status=TaskStatus.DISPATCH,
            paused=True,
            data={"pause_reasons": ["user"]},
            agent_id=agent.id,
            created_at=now - timedelta(days=2),
            updated_at=now - timedelta(hours=24),
        ),
        Task(
            label="Paused stale",
            status=TaskStatus.DISPATCH,
            paused=True,
            data={"pause_reasons": ["user"]},
            agent_id=agent.id,
            created_at=now - timedelta(days=2),
            updated_at=now - timedelta(hours=25),
        ),
        Task(
            label="Terminal newest",
            status=TaskStatus.SUCCESS,
            agent_id=agent.id,
            created_at=now - timedelta(days=1),
            updated_at=now - timedelta(minutes=10),
        ),
        Task(
            label="Terminal second",
            status=TaskStatus.ERROR,
            agent_id=agent.id,
            created_at=now - timedelta(days=1),
            updated_at=now - timedelta(minutes=20),
        ),
        Task(
            label="Terminal third",
            status=TaskStatus.SUCCESS,
            agent_id=agent.id,
            created_at=now - timedelta(days=1),
            updated_at=now - timedelta(minutes=30),
            data={"working_set": {"resources": "unread historical checkpoint"}},
        ),
        Task(
            label="Terminal stale",
            status=TaskStatus.ERROR,
            agent_id=agent.id,
            created_at=now - timedelta(days=1),
            updated_at=now - timedelta(minutes=60),
            data={"working_set": {"resources": "unread historical checkpoint"}},
        ),
    ]
    db.add_all(tasks)
    await db.flush()
    for task in tasks:
        db.add(
            ConversationTaskLink(
                round_id=historical_round.id,
                task_id=task.id,
                action_key=f"task-{task.id}",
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
async def test_linked_work_keeps_every_non_terminal_task_beyond_legacy_limit(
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
    tasks = [
        Task(
            label=f"Queued {index}",
            status=TaskStatus.CREATE,
            agent_id=agent.id,
        )
        for index in range(12)
    ]
    past = datetime.now(timezone.utc) - timedelta(days=7)
    history = [Task(label="Old mission", status=TaskStatus.SUCCESS, agent_id=agent.id,
                    created_at=past, updated_at=past) for _ in range(old_missions)]
    db.add_all([historical_round, *tasks, *history])
    await db.flush()
    db.add_all(
        [
            ConversationTaskLink(
                round_id=historical_round.id,
                task_id=task.id,
                action_key=f"task-{task.id}",
            )
            for task in [*tasks, *history]
        ]
    )
    await db.flush()

    async with measured_reads(db, f"linked work {old_missions} old missions") as reads:
        snapshots = await conversation_service.linked_work_snapshot(room.id)

    assert len(snapshots) == 12
    assert {snapshot["task_id"] for snapshot in snapshots} == {
        str(task.id) for task in tasks
    }
    assert len(reads) <= 3


@pytest.mark.asyncio
async def test_room_task_projection_keeps_the_full_cross_agent_hierarchy(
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
    stale_topic = Topic(title=f"Stale task topic {uuid4().hex[:8]}")
    db.add(stale_topic)
    await db.flush()
    root = Task(
        label="Conversation root",
        status=TaskStatus.EXEC,
        agent_id=agent.id,
        topic_id=stale_topic.id,
    )
    unrelated_parent = Task(label="Outside parent", status=TaskStatus.SUCCESS, agent_id=agent.id)
    unrelated = Task(label="Unrelated", status=TaskStatus.EXEC, agent_id=agent.id)
    db.add_all([round_, root, unrelated_parent, unrelated])
    await db.flush()
    delegated = Task(
        label="Delegated task",
        status=TaskStatus.EXEC,
        agent_id=other_agent.id,
        parent_id=root.id,
        source_task_id=root.id,
    )
    db.add(delegated)
    await db.flush()
    causal_only = Task(
        label="Causal continuation",
        status=TaskStatus.EXEC,
        agent_id=other_agent.id,
        parent_id=unrelated_parent.id,
        source_task_id=delegated.id,
    )
    db.add(causal_only)
    await db.flush()
    grandchild = Task(
        label="Grandchild",
        status=TaskStatus.CREATE,
        agent_id=agent.id,
        parent_id=causal_only.id,
    )
    db.add(grandchild)
    await db.flush()
    db.add(
        ConversationTaskLink(
            round_id=round_.id,
            task_id=root.id,
            action_key="root-task",
        )
    )
    await db.flush()

    first_page = await task_projection.list_room_tasks(room.id, page=1, page_size=2)
    second_page = await task_projection.list_room_tasks(room.id, page=2, page_size=2)
    third_page = await task_projection.list_room_tasks(room.id, page=3, page_size=2)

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
async def test_room_tasks_include_agent_work_outside_the_message_window(
    db: AsyncSession, with_message: bool,
) -> None:
    agent, connection, room = await _scope(db)
    other_agent, _other_connection, other_room = await _scope(db)
    message = await _message(db, connection, room, 1, "Current exchange") if with_message else None
    ongoing = [
        Task(label=f"Ongoing {status.value}", agent_id=agent.id, status=status)
        for status in (TaskStatus.CREATE, TaskStatus.DISPATCH, TaskStatus.PLAN, TaskStatus.EXEC)
    ]
    waiting = Task(
        label="Waiting for a reply", agent_id=agent.id, status=TaskStatus.EXEC,
        paused=True, data={"pause_reasons": ["await"], "awaiting_reply": {"kind": "goal_referrer"}},
    )
    excluded = [
        Task(label="Completed elsewhere", agent_id=agent.id, status=TaskStatus.SUCCESS),
        Task(label="Failed elsewhere", agent_id=agent.id, status=TaskStatus.ERROR),
        Task(label="Manually paused", agent_id=agent.id, status=TaskStatus.EXEC,
             paused=True, data={"pause_reasons": ["user"]}),
        Task(label="Deleted work", agent_id=agent.id, status=TaskStatus.EXEC,
             deleted_at=datetime.now(timezone.utc)),
    ]
    foreign = Task(label="Other agent work", agent_id=other_agent.id, status=TaskStatus.EXEC)
    db.add_all([*ongoing, waiting, *excluded, foreign])
    await db.flush()
    anchor = message.id if message else None

    tree = await task_projection.list_room_tasks(room.id, anchor)
    assert {item.id for item in tree.items} == {task.id for task in [*ongoing, waiting]}
    assert tree.total == len(ongoing) + 1
    assert all(not item.directly_linked for item in tree.items)
    other_tree = await task_projection.list_room_tasks(other_room.id)
    assert [item.id for item in other_tree.items] == [foreign.id]

    ongoing[-1].status = TaskStatus.SUCCESS
    waiting.status = TaskStatus.SUCCESS
    await db.flush()
    refreshed = await task_projection.list_room_tasks(room.id, anchor)
    assert {item.id for item in refreshed.items} == {task.id for task in ongoing[:-1]}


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
    old_task = Task(
        label="Old task",
        status=TaskStatus.SUCCESS,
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
    visible_task = Task(
        label="Visible task",
        status=TaskStatus.SUCCESS,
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
    db.add_all([old_task, visible_task])
    await db.flush()
    db.add_all(
        [
            ConversationTaskLink(
                round_id=old_round.id,
                task_id=old_task.id,
                action_key="old-task",
            ),
            ConversationTaskLink(
                round_id=visible_round.id,
                task_id=visible_task.id,
                action_key="visible-task",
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
        task_id=old_task.id,
        engine_code="fake",
        correlation_id=f"old-{uuid4()}",
        callback_token=uuid4().hex,
        status="success",
        input={},
    )
    visible_run = ProcessRun(
        process_id=definition.id,
        launcher_agent_id=agent.id,
        task_id=visible_task.id,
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

    tasks = await task_projection.list_room_tasks(room.id, visible_message.id)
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

    assert [item.id for item in tasks.items] == [visible_task.id]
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
@pytest.mark.parametrize("release", ["stale_result", "expired"])
async def test_room_never_claims_two_rounds_concurrently(committed_database, release) -> None:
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
    async with get_db_session() as db:
        if release == "expired":
            expired = await db.get(ConversationRound, running.id)
            assert expired is not None
            expired.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
            await db.commit()
            assert await claim_next_round("recover-expired") is None
        else:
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
    monkeypatch.setattr(scheduler, "_scheduler_task", None)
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
        monkeypatch.setattr(mcp, "generate_task_fields", blocked)
    else:
        monkeypatch.setattr(harness, "dispatch_conversation", blocked)
    initial = "@task Prépare le rapport" if phase == "objective" else "Prépare le rapport"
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
            assert not list(await db.scalars(select(Task).where(Task.agent_id == agent.id)))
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
async def test_expired_round_heartbeat_cannot_resurrect_its_owner(inference_db):
    db = inference_db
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
async def test_expired_retired_round_keeps_its_checkpoint_and_excludes_its_input_from_the_successor(inference_db):
    from app.agent.contracts import AgentRunCheckpoint
    from app.services.facade import canonical_authorization_snapshot
    from core.util import get_encryption_service

    db = inference_db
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
async def test_repeated_worker_restarts_do_not_exhaust_conversation_retries(inference_db):
    db = inference_db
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
@pytest.mark.parametrize("state", [
    "completed", "preparing_task", "unknown", "missing", "corrupt", "other_owner", "malformed_result",
])
async def test_worker_restart_preserves_receipts_and_refuses_uncertain_mutations(inference_db, monkeypatch, state):
    from dataclasses import replace
    from app.agent import AgentRunCheckpoint
    from app.conversation import native_scheduler
    from app.conversation.contracts import ConversationLeaseLostError
    from app.services.facade import canonical_authorization_snapshot
    from core.util import get_encryption_service

    def forbid_policy_callback(*_args):
        pytest.fail("The Conversation scheduler delegated its checkpoint verdict to Python.")

    monkeypatch.setattr(native_scheduler, "_fact", forbid_policy_callback)
    db = inference_db
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "Prepare a synthetic report")
    assert await admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await claim_next_round("original-worker")
    turn = await build_turn(round_.id, lease_token=round_.lease_token)
    assert turn.save_checkpoint is not None
    effect = {"tool_name": "task_submit" if state == "preparing_task" else "synthetic_write",
              "status": "completed" if state == "completed" else "started",
              "effect_policy": "idempotent" if state == "preparing_task" else "non_idempotent",
              "result": "Durable synthetic receipt"}
    checkpoint = AgentRunCheckpoint(driver_code="internal", runtime_run_id=str(round_.id),
        status="interrupted", data={"version": 5, "resume_safe": state != "unknown", "effects": [effect],
                                    "message_history": [{"synthetic": "x" * 16000}]})
    if state not in {"missing", "corrupt", "other_owner", "malformed_result"}:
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
    if state != "preparing_task":
        assert await turn.assert_fresh_before_effect()
    if state == "corrupt":
        round_.encrypted_checkpoint = "invalid encrypted checkpoint"
    if state in {"other_owner", "malformed_result"}:
        forged = json.loads(canonical_authorization_snapshot(checkpoint))
        if state == "other_owner":
            forged["runtime_run_id"] = str(uuid4())
        else:
            forged["result"] = {"prompt": "Synthetic", "messages": [{"type": "text", "content": []}]}
        round_.encrypted_checkpoint = get_encryption_service().encrypt(json.dumps(forged))
    round_.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()
    recovered = await claim_next_round("replacement-worker")
    if state in {"completed", "preparing_task"}:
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
        if state in {"corrupt", "other_owner", "malformed_result"}:
            assert round_.last_error == "Conversation recovery checkpoint is unreadable; effects were not replayed."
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
    monkeypatch.setattr(scheduler, "_scheduler_task", None)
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
async def test_response_delivery_recovery_never_sends_twice(inference_db, monkeypatch, receipt_kind):
    db = inference_db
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
    if receipt_saved:
        await db.refresh(response)
        assert outputs[0].message_id == response.id
        assert CONVERSATION_OUTPUT_PENDING_METADATA_KEY not in response.metadata_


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
    acknowledgement = "J’ai créé et lancé la tâche « Dire bonjour »."
    result = AIResult(
        prompt="@task dis bonjour",
        result=acknowledgement,
        messages=[
            AIMessage(
                type="tool",
                tool_name="task_submit",
                content="Task admission completed",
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
async def test_terminal_task_failure_creates_message_with_redacted_cause(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "prépare le rapport")
    assert await admit_message(
        message, agent_id=agent.id, connection_id=connection.id, language="fr"
    )
    round_ = await claim_next_round("task-worker")
    assert round_ is not None
    task = Task(
        label="Rapport mensuel",
        objective="Préparer le rapport.",
        status=TaskStatus.ERROR,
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
    db.add(task)
    await db.flush()
    attempt = TaskAttempt(
        task_id=task.id,
        attempt_number=1,
        phase=TaskStatus.DISPATCH.value,
        status=TaskAttemptStatus.ERROR.value,
        worker_id="task-worker",
        lease_token=uuid4(),
        error=task.last_error,
    )
    link = ConversationTaskLink(
        round_id=round_.id,
        task_id=task.id,
        action_key=f"task-{uuid4()}",
        notification_task_attempt_count=0,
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

    assert await claim_next_task_notification() == link.id
    await deliver_task_notification(link.id)
    await db.refresh(link)

    assert link.notification_state == "DELIVERED"
    assert link.notification_message_id is not None
    assert link.notification_task_attempt_count == 1
    assert transaction_states == [False]
    assert sent == [
        (
            room.id,
            "⚠️ Un problème s’est produit pendant la tâche « Rapport mensuel » et "
            "je n’ai pas pu la terminer.\n\nCause : HTTP 401 api_key=[redacted]",
        )
    ]

    task.attempt_count = 2
    retry_attempt = TaskAttempt(
        task_id=task.id,
        attempt_number=2,
        phase=TaskStatus.DISPATCH.value,
        status=TaskAttemptStatus.ERROR.value,
        worker_id="task-worker-retry",
        lease_token=uuid4(),
        error="HTTP 503 provider unavailable",
    )
    task.last_error = retry_attempt.error
    task.execution_result = {
        "prompt": "Préparer le rapport.",
        "result": retry_attempt.error,
        "success": False,
        "cost": 0.0,
    }
    db.add(retry_attempt)
    await db.commit()

    assert await claim_next_task_notification() == link.id
    await deliver_task_notification(link.id)
    await db.refresh(link)
    assert link.notification_task_attempt_count == 2
    assert transaction_states == [False, False]
    assert len(sent) == 2
    assert "HTTP 503 provider unavailable" in sent[1][1]


@pytest.mark.asyncio
@pytest.mark.parametrize("attachment_failure", [None, "metadata", "metadata_database", "transfer", "receipt", "projection", "timeout", "working_set"])
async def test_terminal_task_success_delivers_its_result_once(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
    attachment_failure: str | None,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "calcule")
    assert await admit_message(
        message, agent_id=agent.id, connection_id=connection.id, language="fr"
    )
    round_ = await claim_next_round("successful-task-worker")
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
            monkeypatch.setattr("app.task.upsert_working_resource", AsyncMock(side_effect=RuntimeError("Receipt unavailable")))
        if attachment_failure == "projection":
            monkeypatch.setattr("app.conversation.artifact_delivery.resolve_presented_artifacts", AsyncMock(side_effect=LookupError("Optional projection failed")))
        if attachment_failure == "timeout":
            async def slow_metadata(*_args):
                await asyncio.Event().wait()

            monkeypatch.setattr("app.conversation.artifact_delivery.resource_info", slow_metadata)
            monkeypatch.setattr(conversation_service, "TASK_NOTIFICATION_ARTIFACT_TIMEOUT_SECONDS", 0.01)
        if attachment_failure == "metadata_database":
            async def failed_metadata(*_args):
                await db.execute(sql_text("SELECT 1 / 0"))

            monkeypatch.setattr("app.conversation.artifact_delivery.resource_info", failed_metadata)
    task = Task(
        label="Calcul",
        objective="Calcule 4 + 3.",
        status=TaskStatus.SUCCESS,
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
        task.data = {"working_set": {"resources": [{"resource_type": "invalid"}]}}
    db.add(task)
    await db.flush()
    db.add_all(
        [
            TaskAttempt(
                task_id=task.id,
                attempt_number=1,
                phase=TaskStatus.DISPATCH.value,
                status=TaskAttemptStatus.SUCCESS.value,
                worker_id="successful-task-worker",
                lease_token=uuid4(),
            ),
            ConversationTaskLink(
                round_id=round_.id,
                task_id=task.id,
                action_key=f"task-{uuid4()}",
                notification_task_attempt_count=0,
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
        select(ConversationTaskLink).where(ConversationTaskLink.task_id == task.id)
    )
    assert link is not None
    link_id = link.id
    room_id = room.id
    assert await claim_next_task_notification() == link.id
    await deliver_task_notification(link_id)
    await db.refresh(link)

    assert sent == [(room_id, result_text)]
    assert transaction_states == [False]
    assert link.notification_state == "DELIVERED"
    assert link.notification_message_id is not None
    assert link.notification_task_attempt_count == 1
    assert await claim_next_task_notification() is None
    await deliver_task_notification(link.id)
    assert len(sent) == 1


@pytest.mark.asyncio
@pytest.mark.parametrize("already_uploaded", [False, True])
@pytest.mark.parametrize("text_already_delivered", [False, True])
@pytest.mark.parametrize("attachment_unavailable", [False, True])
async def test_terminal_task_copies_presented_provider_file_to_origin_room(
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
    round_ = await claim_next_round("artifact-task-worker")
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
    task = Task(
        label="Page HTML",
        objective="Crée index.html.",
        status=TaskStatus.SUCCESS,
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
    db.add(task)
    await db.flush()
    link = ConversationTaskLink(
        round_id=round_.id,
        task_id=task.id,
        action_key=f"task-{uuid4()}",
        notification_task_attempt_count=0,
    )
    db.add_all(
        [
            TaskAttempt(
                task_id=task.id,
                attempt_number=1,
                phase=TaskStatus.DISPATCH.value,
                status=TaskAttemptStatus.SUCCESS.value,
                worker_id="artifact-task-worker",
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
            ResourceContext(agent_id=agent.id, runtime="hermes", task_id=task.id),
            f"chat-test://{room.id}/index.html", b"<html>page</html>",
        )
        source_uri = mutation.uri
        task.execution_result = {**task.execution_result, "result": f"Votre fichier : {source_uri}"}
        # The image tool returns the URI without a generic artifact effect. Only
        # the receipt written by resource_create proves delivery after a reload.
        from app.file_share import ResourceDescriptor
        monkeypatch.setattr("app.conversation.artifact_delivery.resource_info", AsyncMock(
            return_value=ResourceDescriptor(uri=source_uri, name="index.html")))
        await db.commit()
        await db.refresh(task)
        assert upload.await_count == 1

    sent: list[tuple[UUID | str, str]] = []
    _install_messenger(monkeypatch, db, connection, room, sent)
    if text_already_delivered:
        task.execution_result = {
            **task.execution_result,
            "messages": [{
                "type": "tool", "tool_name": "messenger_room_send_message",
                "tool_arguments": {"room_id": room.external_id, "message": task.execution_result["result"]},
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

    claimed = await claim_next_task_notification()
    if text_already_delivered and already_uploaded:
        assert claimed is None
    else:
        assert claimed == link.id
        await deliver_task_notification(link.id)
    await db.refresh(task)
    await db.refresh(link)

    expected_text = f"Votre fichier : {source_uri}" if attachment_unavailable and not already_uploaded else "Votre fichier : index.html"
    assert sent == ([] if text_already_delivered else [(room.id, expected_text)])
    assert delivery.await_count == (0 if already_uploaded else 1)
    if not already_uploaded:
        resource_ctx, _messenger, target_room, delivered_source = delivery.await_args.args
        assert resource_ctx.task_id == task.id
        assert target_room == room.id
        assert delivered_source == source_uri
    receipts = [
        item
        for item in parse_working_set(task).active()
        if item.resource_type == "delivery_receipt"
        and item.metadata.get("tool") == "conversation_task_notification"
    ]
    assert len(receipts) == (0 if already_uploaded or attachment_unavailable else 1)
    if receipts:
        assert receipts[0].metadata["destination_room_id"] == str(room.id)
        assert receipts[0].metadata["connection_id"] == connection.id
    assert link.notification_state == ("SKIPPED" if text_already_delivered else "DELIVERED")
    assert await claim_next_task_notification() is None


@pytest.mark.asyncio
@pytest.mark.parametrize("delivered_text", ["résultat", "progression", "failed", "another_room"])
async def test_terminal_task_success_skips_only_an_already_delivered_result(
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
    task = Task(
        label="Travail",
        status=TaskStatus.SUCCESS,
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
    db.add(task)
    await db.flush()
    link = ConversationTaskLink(
        round_id=round_.id,
        task_id=task.id,
        action_key=f"task-{uuid4()}",
        notification_task_attempt_count=0,
    )
    db.add_all(
        [
            TaskAttempt(
                task_id=task.id,
                attempt_number=1,
                phase=TaskStatus.DISPATCH.value,
                status=TaskAttemptStatus.SUCCESS.value,
                worker_id="delivery-proof-worker",
                lease_token=uuid4(),
            ),
            link,
        ]
    )
    await db.commit()

    claimed = await claim_next_task_notification()
    await db.refresh(link)
    if delivered_text == "résultat":
        assert claimed is None
        assert link.notification_state == "SKIPPED"
        assert link.notification_task_attempt_count == 1
    else:
        assert claimed == link.id
        assert link.notification_state == "SENDING"


@pytest.mark.asyncio
@pytest.mark.parametrize(("initial_status", "reasons", "action"), [
    (TaskStatus.ERROR, None, "retried"),
    (TaskStatus.DISPATCH, ["user"], "resumed"),
    (TaskStatus.DISPATCH, ["user", "await"], "resumed"),
    (TaskStatus.DISPATCH, [], "resumed"),
    (TaskStatus.DISPATCH, ["await"], "unchanged"),
    (TaskStatus.SUCCESS, None, "retried"),
    (TaskStatus.SUCCESS, None, "unchanged"),
])
async def test_conversation_task_resume_uses_the_durable_state(inference_db, monkeypatch, initial_status, reasons, action):
    from app.conversation import ConversationTurn
    from app.conversation.mcp import task_pause, task_resume
    from app.services import McpToolContext
    from app.task import native_tree

    assert native_tree.retry_supported()
    db = inference_db
    agent, connection, room = await _scope(db)
    original_result = {"prompt": "", "result": "Previous result", "success": initial_status == TaskStatus.SUCCESS}
    data = {"receipt": "existing-effect"}
    if initial_status == TaskStatus.SUCCESS and action == "retried":
        data["objective_blocker"] = "Waiting for a verified source."
    if reasons:
        data["pause_reasons"] = reasons
    task = Task(
        label="Report", objective="<p>Prepare the report.</p>",
        status=initial_status, agent_id=agent.id, paused=reasons is not None,
        messenger_connection_id=connection.id, message_group_id=room.external_id,
        last_error="Source temporarily unavailable" if initial_status == TaskStatus.ERROR else None,
        attempt_count=1, execution_result=original_result, data=data,
    )
    db.add(task)
    await db.commit()
    wake = MagicMock()
    monkeypatch.setattr("app.task.runner.go_next", wake)
    ctx = McpToolContext(
        agent_id=agent.id, runtime="internal", conversation_only=True,
        resources={"conversation_turn": ConversationTurn(
            room_id=room.id, round_id=uuid4(), agent_id=agent.id, language="fr",
            objective="Poursuis cette tâche.", messages=(),
            messaging_context={"connection_id": connection.id, "room_id": room.external_id},
        )},
    )

    uri = f"galaris://task/{task.id}"
    original_revision = task.revision
    result = await task_resume(ctx, task_id=uri)

    await db.refresh(task)
    assert result["resource_uri"] == uri
    assert result["action"] == action
    assert task.status == (TaskStatus.DISPATCH if action == "retried" else initial_status)
    assert task.objective == "<p>Prepare the report.</p>"
    assert task.data["receipt"] == "existing-effect"
    assert "objective_blocker" not in task.data
    assert task.data.get("pause_reasons", []) == [reason for reason in reasons or [] if reason != "user"]
    assert task.paused == ("await" in (reasons or []))
    assert task.attempt_count == 1
    assert task.last_error is None
    assert task.execution_result == (None if action == "retried" else original_result)
    assert len(list(await db.scalars(select(Task).where(Task.agent_id == agent.id)))) == 1
    if action == "unchanged":
        assert result["revision"] == original_revision
        wake.assert_not_called()
    else:
        wake.assert_called_once_with(task.id, fast=True)
    wake.reset_mock()
    repeated = await task_resume(ctx, task_id=uri)
    assert repeated["action"] == "unchanged"
    assert repeated["revision"] == result["revision"]
    wake.assert_not_called()
    if reasons == ["user", "await"]:
        paused = await task_pause(ctx, task_id=uri)
        assert paused["resource_uri"] == uri
        await db.refresh(task)
        assert task.paused and task.data["pause_reasons"] == ["await", "user"]
        assert task.data["receipt"] == "existing-effect"


@pytest.mark.asyncio
@pytest.mark.parametrize("initial_status", [TaskStatus.EXEC, TaskStatus.SUCCESS, TaskStatus.ERROR])
async def test_conversation_stop_preserves_terminal_state_on_repeated_request(
    db: AsyncSession, initial_status: TaskStatus,
) -> None:
    from app.conversation import ConversationTurn
    from app.conversation.mcp import task_cancel
    from app.services import McpToolContext

    agent, connection, room = await _scope(db)
    task = Task(
        label="Travail à arrêter",
        status=initial_status,
        agent_id=agent.id,
        last_error="Cause initiale" if initial_status == TaskStatus.ERROR else None,
        execution_result={"prompt": "", "result": "Résultat conservé", "success": True},
        data={"receipt": "existing-effect"},
    )
    db.add(task)
    await db.commit()
    before = (task.revision, task.last_error, task.updated_at)
    ctx = McpToolContext(
        agent_id=agent.id,
        runtime="internal",
        conversation_only=True,
        resources={"conversation_turn": ConversationTurn(
            room_id=room.id, round_id=uuid4(), agent_id=agent.id, language="fr",
            objective="Arrête cette tâche", messages=(),
            messaging_context={"connection_id": connection.id, "room_id": room.external_id},
        )},
    )

    first = await task_cancel(ctx, task_id=f"galaris://task/{task.id}")
    await db.commit()
    await db.refresh(task)
    after_first = (task.revision, task.last_error, task.updated_at)
    second = await task_cancel(ctx, task_id=f"galaris://task/{task.id}")
    await db.commit()
    await db.refresh(task)

    expected = TaskStatus.ERROR if initial_status == TaskStatus.EXEC else initial_status
    assert first["status"] == second["status"] == expected.value
    assert first["operational_state"] == second["operational_state"] == "TERMINAL"
    assert first["result"] == second["result"] == "Résultat conservé"
    assert task.status == expected
    assert task.data == {"receipt": "existing-effect"}
    assert (task.revision, task.last_error, task.updated_at) == after_first
    if initial_status != TaskStatus.EXEC:
        assert after_first == before

    # A terminal state must not bypass the agent scope check.
    other_agent, _, _ = await _scope(db)
    other_ctx = McpToolContext(
        agent_id=other_agent.id, runtime="internal", resources=ctx.resources, conversation_only=True,
    )
    with pytest.raises(PermissionError, match="current conversation agent"):
        await task_cancel(other_ctx, task_id=f"galaris://task/{task.id}")


@pytest.mark.asyncio
async def test_cancelled_task_does_not_create_failure_notification(
    db: AsyncSession,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "lance puis arrête")
    assert await admit_message(
        message, agent_id=agent.id, connection_id=connection.id, language="fr"
    )
    round_ = await claim_next_round("cancelled-task-worker")
    assert round_ is not None
    task = Task(
        label="Tâche arrêtée",
        status=TaskStatus.ERROR,
        agent_id=agent.id,
        attempt_count=1,
    )
    db.add(task)
    await db.flush()
    db.add_all(
        [
            TaskAttempt(
                task_id=task.id,
                attempt_number=1,
                phase=TaskStatus.DISPATCH.value,
                status=TaskAttemptStatus.CANCELLED.value,
                worker_id="cancelled-task-worker",
                lease_token=uuid4(),
            ),
            ConversationTaskLink(
                round_id=round_.id,
                task_id=task.id,
                action_key=f"task-{uuid4()}",
            ),
        ]
    )
    await db.commit()

    assert await claim_next_task_notification() is None


@pytest.mark.asyncio
async def test_historical_task_failure_is_not_notified_retroactively(
    db: AsyncSession,
) -> None:
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "ancien travail")
    assert await admit_message(
        message, agent_id=agent.id, connection_id=connection.id, language="fr"
    )
    round_ = await claim_next_round("historical-task-worker")
    assert round_ is not None
    task = Task(
        label="Ancienne tâche en échec",
        status=TaskStatus.ERROR,
        agent_id=agent.id,
        attempt_count=1,
    )
    db.add(task)
    await db.flush()
    db.add_all(
        [
            TaskAttempt(
                task_id=task.id,
                attempt_number=1,
                phase=TaskStatus.DISPATCH.value,
                status=TaskAttemptStatus.ERROR.value,
                worker_id="historical-task-worker",
                lease_token=uuid4(),
                error="ancienne erreur",
            ),
            ConversationTaskLink(
                round_id=round_.id,
                task_id=task.id,
                action_key=f"task-{uuid4()}",
                notification_task_attempt_count=None,
            ),
        ]
    )
    await db.commit()

    assert await claim_next_task_notification() is None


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
@pytest.mark.parametrize("kind", ["task", "process"])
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
    if kind == "task":
        work = Task(label="Completed work", status=TaskStatus.ERROR, feedback="Preserved result")
        db.add(work)
        await db.flush()
        link = ConversationTaskLink(round_id=round_.id, task_id=work.id, action_key="notification")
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
@pytest.mark.parametrize("kind", ["task", "process"])
async def test_remote_success_before_local_commit_recovers_unknown_without_resend(db, monkeypatch, kind):
    """The remote effect cannot be rolled back when recording its receipt fails."""
    from datetime import timedelta
    from sqlalchemy import update
    import app.messenger as messenger_package

    agent, connection, room = await _scope(db)
    round_ = ConversationRound(room_id=room.id, status="SUCCEEDED", delivery_state="DELIVERED")
    db.add(round_)
    await db.flush()
    if kind == "task":
        work = Task(label="Durable result", agent_id=agent.id, status=TaskStatus.ERROR,
                    attempt_count=1, last_error="Preserved error")
        db.add(work)
        await db.flush()
        db.add(TaskAttempt(task_id=work.id, attempt_number=1, phase="DISPATCH", status="ERROR",
                           worker_id="crashed", lease_token=uuid4()))
        link = ConversationTaskLink(round_id=round_.id, task_id=work.id, action_key="crash",
                                    notification_task_attempt_count=1)
        deliver = deliver_task_notification
        claim = claim_next_task_notification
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
