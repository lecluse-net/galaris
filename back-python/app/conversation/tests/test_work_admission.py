import asyncio
from datetime import datetime, timezone
from contextlib import asynccontextmanager
from dataclasses import replace
from types import SimpleNamespace
from typing import AsyncIterator
from unittest.mock import AsyncMock
from uuid import UUID, uuid4

import pytest

from app.conversation import ConversationTurn
from app.conversation import mcp as conversation_mcp
from app.conversation.work_objective import PreparedWorkFields
from app.conversation.models import ConversationWorkLink
from app.agent.contracts import (
    ExecutionResult,
    ReasoningEffort,
    WorkingResource,
    WorkingSet,
)
from app.work import amendment_service
from app.work.models import Work, WorkStatus
from app.work.schemas import WorkCreate
from app.work.working_set import WORKING_SET_DATA_KEY
from app.services import McpToolContext
from app.services.contracts import ToolArgumentsRejectedError


def _turn(
    *,
    topic_id: UUID | None = None,
    contact_memory_item_id: UUID | None = None,
    reasoning_effort_override: ReasoningEffort | None = None,
    messages: tuple[dict[str, object], ...] = (),
) -> ConversationTurn:
    return ConversationTurn(
        room_id=uuid4(),
        round_id=uuid4(),
        agent_id=7,
        language="fr",
        objective="Ajoute aussi une version PDF.",
        messages=messages,
        messaging_context={
            "connection_id": 19,
            "service_id": 23,
            "platform": "matrix",
            "room_id": "room-1",
            "participant_id": "nicolas",
        },
        topic_id=topic_id,
        reasoning_effort_override=reasoning_effort_override,
        contact_memory_item_id=contact_memory_item_id,
    )


def _work(**values: object) -> Work:
    defaults: dict[str, object] = {
        "id": uuid4(),
        "revision": 4,
        "label": "Rapport",
        "objective": "Préparer le rapport.",
        "status": WorkStatus.DISPATCH,
        "paused": False,
        "ai": True,
        "cost": 0.0,
        "agent_id": 7,
        "messenger_connection_id": 19,
        "message_platform": "matrix",
        "message_group_id": "room-1",
    }
    defaults.update(values)
    return Work(**defaults)


@pytest.mark.asyncio
async def test_superseded_document_presentation_is_control_flow_not_permission_failure(monkeypatch):
    from app.conversation import ConversationSuperseded, document_display

    turn = replace(_turn(), assert_fresh_before_effect=AsyncMock(return_value=False))
    authorize = AsyncMock()
    publish = AsyncMock()
    monkeypatch.setattr(document_display, "can_display_conversation_document", AsyncMock(return_value=True))
    monkeypatch.setattr(document_display, "_authorize_read", authorize)
    monkeypatch.setattr(document_display, "_publisher", publish)
    document_id = uuid4()
    with pytest.raises(ConversationSuperseded):
        await document_display.display_conversation_document(turn, document_id)
    authorize.assert_awaited_once_with(document_id, turn.agent_id)
    publish.assert_not_awaited()


@pytest.mark.asyncio
async def test_work_run_refuses_cross_context_arguments(monkeypatch) -> None:
    submit = AsyncMock()
    delegate = AsyncMock()
    monkeypatch.setattr(conversation_mcp, "work_submit", submit)
    monkeypatch.setattr(conversation_mcp, "delegate_agent_work", delegate)
    chat = McpToolContext(agent_id=7, runtime="internal", conversation_only=True)
    work = McpToolContext(agent_id=7, runtime="internal", work_id=uuid4())

    with pytest.raises(ToolArgumentsRejectedError, match="Omit agent_id in conversation"):
        await conversation_mcp.work_run(chat, objective="Delegate", label="Synthetic", agent_id=8)
    with pytest.raises(ToolArgumentsRejectedError, match="Omit agent_id only"):
        await conversation_mcp.work_run(work, objective="Submit")
    with pytest.raises(ToolArgumentsRejectedError, match="omit agent_id"):
        await conversation_mcp.work_run(work, objective="Amend", label="Synthetic",
                                        agent_id=8, disposition="AMEND_CURRENT")
    with pytest.raises(ToolArgumentsRejectedError, match="inherits"):
        await conversation_mcp.work_run(work, objective="Delegate", label="Synthetic", agent_id=8,
                                         project_task_uri="galaris://project_task/12")
    with pytest.raises(ToolArgumentsRejectedError, match="project_task"):
        await conversation_mcp.work_run(chat, objective="Submit", project_task_uri="galaris://project_task/01")
    submit.assert_not_awaited()
    delegate.assert_not_awaited()
    await conversation_mcp.work_run(chat, objective="Submit", effort="high")
    submit.assert_awaited_once_with(chat, objective="Submit", label="", mode="auto", disposition="CREATE_NEW",
                                   target_work_id=None, expected_revision=None, reason=None, project_task_uri=None)
    delegate.assert_not_awaited()


def test_dispatch_controls_are_normalized_before_work_creation() -> None:
    assert conversation_mcp._dispatch_forces("auto") == (None, None)
    assert conversation_mcp._dispatch_forces("exec") == ("EXEC", None)
    assert conversation_mcp._dispatch_forces("plan") == ("PLAN", "high")


@pytest.mark.asyncio
async def test_work_submit_leaves_exec_effort_to_the_dispatcher(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    turn = _turn()
    create = AsyncMock(return_value={"created": True})
    monkeypatch.setattr(conversation_mcp, "_create_conversation_work", create)
    monkeypatch.setattr(conversation_mcp, "_validate_dispatch_mode", AsyncMock())
    ctx = McpToolContext(
        agent_id=7,
        runtime="internal",
        conversation_only=True,
        resources={"conversation_turn": turn},
    )

    result = await conversation_mcp.work_run(
        ctx,
        objective="Contrôle puis pousse le dépôt.",
        mode="exec",
    )

    assert result == {"created": True}
    assert create.await_args.kwargs["normalized_effort"] == "standard"
    assert create.await_args.kwargs["forced_route"] == "EXEC"
    assert create.await_args.kwargs["forced_effort"] is None


@pytest.mark.asyncio
async def test_work_submit_forwards_explicit_plan_to_dispatcher(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    turn = _turn()
    create = AsyncMock(return_value={"created": True})
    validate_mode = AsyncMock()
    monkeypatch.setattr(conversation_mcp, "_create_conversation_work", create)
    monkeypatch.setattr(conversation_mcp, "_validate_dispatch_mode", validate_mode)
    ctx = McpToolContext(
        agent_id=7,
        runtime="internal",
        resources={"conversation_turn": turn},
    )

    result = await conversation_mcp.work_submit(
        ctx,
        objective="Fais-le avec le contexte complet.",
        mode="plan",
    )

    assert result == {"created": True}
    validate_mode.assert_awaited_once_with(turn, "plan")
    assert create.await_args.kwargs["forced_route"] == "PLAN"
    assert create.await_args.kwargs["forced_effort"] == "high"




@pytest.mark.asyncio
async def test_direct_admission_forwards_work_dispatch_controls(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    turn = _turn()
    fresh = AsyncMock(return_value=turn)
    create = AsyncMock(return_value={"created": True})

    @asynccontextmanager
    async def fake_db_session() -> AsyncIterator[None]:
        yield

    monkeypatch.setattr("core.database.get_db_session", fake_db_session)
    monkeypatch.setattr(conversation_mcp, "_fresh", fresh)
    validate_mode = AsyncMock()
    monkeypatch.setattr(conversation_mcp, "_validate_dispatch_mode", validate_mode)
    monkeypatch.setattr(conversation_mcp, "_create_conversation_work", create)
    monkeypatch.setattr(conversation_mcp, "_existing_admitted_work", AsyncMock(return_value=None))
    monkeypatch.setattr(conversation_mcp, "generate_work_fields", AsyncMock(
        return_value=PreparedWorkFields("Rapport", "Fais ça", 0.0),
    ))

    result = await conversation_mcp.admit_background_work(
        turn,
        "  Fais ça  ",
        forced_route="PLAN",
        forced_effort="high",
        auto_approve=True,
    )

    assert result == {"created": True}
    assert create.await_args.kwargs["clean_objective"] == "Fais ça"
    assert create.await_args.kwargs["normalized_effort"] == "high"
    assert create.await_args.kwargs["forced_route"] == "PLAN"
    assert create.await_args.kwargs["forced_effort"] == "high"
    assert create.await_args.kwargs["auto_approve"] is True
    validate_mode.assert_awaited_once_with(turn, "plan")


@pytest.mark.asyncio
async def test_work_creation_is_cancelled_when_turn_becomes_stale_during_generation(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    freshness = AsyncMock(return_value=False)
    turn = replace(_turn(), assert_fresh_before_effect=freshness)
    db = SimpleNamespace(scalar=AsyncMock(return_value=None))
    generate = AsyncMock(return_value=PreparedWorkFields("Rapport", "Objectif complet", 0.01))
    lineage = AsyncMock()
    monkeypatch.setattr(conversation_mcp, "get_db", lambda: db)
    monkeypatch.setattr(conversation_mcp, "generate_work_fields", generate)
    monkeypatch.setattr(conversation_mcp, "_turn_lineage", lineage)
    with pytest.raises(asyncio.CancelledError, match="before Work admission"):
        await conversation_mcp.admit_background_work(turn, "Vas-y.")

    assert freshness.await_count == 1
    generate.assert_awaited_once()
    lineage.assert_not_awaited()


@pytest.mark.asyncio
async def test_new_post_cancels_blocked_objective_before_any_work_is_created(monkeypatch):
    entered = asyncio.Event()
    pending = asyncio.Event()
    cancelled = asyncio.Event()
    async def generate(*args, **kwargs):
        entered.set()
        try:
            await asyncio.Event().wait()
        finally:
            cancelled.set()
    async def newer_input():
        return pending.is_set()
    turn = replace(_turn(), should_interrupt=newer_input)
    monkeypatch.setattr(conversation_mcp, "_existing_admitted_work", AsyncMock(return_value=None))
    monkeypatch.setattr(conversation_mcp, "generate_work_fields", generate)
    lineage = AsyncMock()
    monkeypatch.setattr(conversation_mcp, "_turn_lineage", lineage)
    run = asyncio.create_task(conversation_mcp.admit_background_work(turn, "Prepare report"))
    try:
        await asyncio.wait_for(entered.wait(), 2)
        pending.set()
        with pytest.raises(asyncio.CancelledError):
            await asyncio.wait_for(run, 2)
        assert cancelled.is_set()
        lineage.assert_not_awaited()
    finally:
        run.cancel()
        await asyncio.gather(run, return_exceptions=True)


@pytest.mark.asyncio
async def test_idempotent_retry_does_not_rebuild_an_existing_work_objective(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    turn = _turn()
    existing = _work()
    lookup = AsyncMock(return_value=existing)
    creation_result = AsyncMock(return_value={"created": False, "id": str(existing.id)})
    generate = AsyncMock()
    monkeypatch.setattr(conversation_mcp, "_existing_admitted_work", lookup)
    monkeypatch.setattr(conversation_mcp, "_creation_result", creation_result)
    monkeypatch.setattr(conversation_mcp, "generate_work_fields", generate)

    result = await conversation_mcp._create_conversation_work(
        turn,
        clean_label="Rapport",
        clean_objective="Construire le rapport.",
        normalized_effort="standard",
        action_key="submit:stable",
        requested_disposition="CREATE_NEW",
    )

    assert result["created"] is False
    lookup.assert_awaited_once_with(turn, "submit:stable")
    generate.assert_not_awaited()


@pytest.mark.asyncio
async def test_turn_lineage_respects_a_cleared_durable_round_topic(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    turn = _turn(topic_id=uuid4(), contact_memory_item_id=uuid4())
    db = SimpleNamespace(
        execute=AsyncMock(return_value=SimpleNamespace(one_or_none=lambda: SimpleNamespace(
            topic_id=None, contact_memory_item_id=None,
        ))),
    )
    monkeypatch.setattr("app.conversation.facade.get_db", lambda: db)

    assert await conversation_mcp._turn_lineage(turn) == (None, None)


@pytest.mark.asyncio
async def test_free_form_choice_resolution_uses_the_exact_turn_scope(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    turn = _turn(messages=({"text": "Non, surtout pas comme ça."},))
    freshness = AsyncMock(return_value=True)
    turn = replace(turn, assert_fresh_before_effect=freshness)
    resolution = SimpleNamespace(
        interaction_id=uuid4(),
        kind="hermes_approval",
        option_id="deny",
    )
    resolve = AsyncMock(return_value=(resolution, True))
    monkeypatch.setattr("app.messenger.resolve_pending_choice", resolve)
    ctx = McpToolContext(
        agent_id=7,
        runtime="internal",
        resources={"conversation_turn": turn},
    )

    result = await conversation_mcp.chat_choice_resolve(
        ctx,
        reference="#DEC1DE42",
        option_id="deny",
    )

    freshness.assert_awaited_once()
    resolve.assert_awaited_once_with(
        reference="#DEC1DE42",
        option_id="deny",
        response_text="Non, surtout pas comme ça.",
        agent_id=7,
        connection_id=19,
        service_id=23,
        room_id="room-1",
        user_id="nicolas",
    )
    assert result["status"] == "RESOLVED"


@pytest.mark.asyncio
@pytest.mark.parametrize("direct", [False, True])
async def test_attachment_words_do_not_override_work_admission(monkeypatch, direct) -> None:
    base = _turn()
    turn = ConversationTurn(
        room_id=base.room_id,
        round_id=base.round_id,
        agent_id=base.agent_id,
        language=base.language,
        objective="Joins le fichier existant au document après sa correction.",
        messages=base.messages,
        messaging_context=base.messaging_context,
    )
    ctx = McpToolContext(
        agent_id=7,
        runtime="internal",
        resources={"conversation_turn": turn},
    )

    create = AsyncMock(return_value={"created": True})
    monkeypatch.setattr(conversation_mcp, "_create_conversation_work", create)
    monkeypatch.setattr(conversation_mcp, "_validate_dispatch_mode", AsyncMock())
    if direct:
        monkeypatch.setattr(conversation_mcp, "_existing_admitted_work", AsyncMock(return_value=None))
        monkeypatch.setattr(conversation_mcp, "generate_work_fields", AsyncMock(
            return_value=PreparedWorkFields("Correction", turn.objective, 0.0),
        ))
        result = await conversation_mcp.admit_background_work(
            turn, "Corrige le document et joins le fichier existant.",
        )
    else:
        result = await conversation_mcp.work_submit(
            ctx,
            objective="Corrige le document et joins le fichier existant.",
        )
    assert result == {"created": True}
    create.assert_awaited_once()


@pytest.mark.asyncio
async def test_work_list_summary_omits_result_and_keeps_resource_references(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    work = _work(
        objective="o" * 900,
        last_error="e" * 900,
        data={
            WORKING_SET_DATA_KEY: WorkingSet(
                version=1,
                resources=[
                    WorkingResource(
                        resource_type="file",
                        role="final_artifact",
                        reference="report.pdf",
                        label="Rapport final",
                    )
                ],
            ).model_dump(mode="json")
        },
    )
    work.set_execution_result(
        ExecutionResult(prompt="p", result="r" * 20_000, success=True)
    )
    monkeypatch.setattr(
        "app.work.operational_state.inspect_operational_state",
        AsyncMock(return_value={"operational_state": "EXECUTING"}),
    )

    result = await conversation_mcp._work_summary_dict(work)

    assert "result" not in result
    assert len(result["objective"]) == 500
    assert len(result["last_error"]) == 500
    assert result["working_set"] == [
        {
            "resource_type": "file",
            "role": "final_artifact",
            "reference": "report.pdf",
            "label": "Rapport final",
            "revision": None,
            "state": "active",
        }
    ]


@pytest.mark.asyncio
async def test_created_work_inherits_latest_round_topic(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    topic_id = uuid4()
    contact_id = uuid4()
    current_id = uuid4()
    turn = _turn(
        reasoning_effort_override="xhigh",
        messages=(
            {
                "messenger_message_id": str(current_id),
                "external_message_id": "current-remote-id",
                "text": "Construis une scène 3D.",
                "sender_external_id": "nicolas",
                "sender_display_name": "Nicolas",
            },
        )
    )
    created_work = _work(id=uuid4(), status=WorkStatus.CREATE)
    built: list[WorkCreate] = []
    added: list[object] = []
    db = SimpleNamespace(
        scalar=AsyncMock(return_value=None),
        get=AsyncMock(
            return_value=SimpleNamespace(
                topic_id=topic_id,
                contact_memory_item_id=contact_id,
                requester_user_id=None,
            )
        ),
        add=added.append,
        flush=AsyncMock(),
        commit=AsyncMock(),
        refresh=AsyncMock(),
    )
    monkeypatch.setattr(conversation_mcp, "get_db", lambda: db)
    monkeypatch.setattr("app.conversation.facade.get_db", lambda: SimpleNamespace(
        execute=AsyncMock(return_value=SimpleNamespace(one_or_none=lambda: SimpleNamespace(
            topic_id=topic_id, contact_memory_item_id=contact_id,
        ))),
    ))
    monkeypatch.setattr(
        "app.work.work_service.build",
        lambda work_data: built.append(work_data) or created_work,
    )
    monkeypatch.setattr("app.work.work_service.publish_created", AsyncMock())
    monkeypatch.setattr("app.work.runner.go_next", lambda _work_id: None)
    monkeypatch.setattr(
        "app.work.operational_state.inspect_operational_state",
        AsyncMock(return_value={}),
    )
    generate = AsyncMock(side_effect=RuntimeError("Objective generation is unavailable"))
    monkeypatch.setattr(conversation_mcp, "generate_work_fields", generate)
    ctx = McpToolContext(
        agent_id=7,
        runtime="internal",
        resources={"conversation_turn": turn},
    )

    result = await conversation_mcp.work_submit(
        ctx,
        label="Rapport",
        objective="Préparer le rapport.",
    )

    assert result["created"] is True
    assert created_work.topic_id == topic_id
    assert created_work.contact_memory_item_id == contact_id
    work_create = built[0]
    assert work_create.label == "Rapport"
    from core.util import visible_text

    assert visible_text(work_create.objective) == "Préparer le rapport."
    assert work_create.cost == 0
    assert work_create.reasoning_effort_override == "xhigh"
    assert work_create.data["message_id"] == "current-remote-id"
    assert work_create.data["text"] == "Construis une scène 3D."
    assert work_create.data["room_id"] == "room-1"
    assert work_create.data["group_id"] == "room-1"
    assert work_create.data["connection_id"] == 19
    assert work_create.data["sender.user_id"] == "nicolas"
    assert work_create.data["sender.nickname"] == "Nicolas"
    assert work_create.data["sender.display_name"] == "Nicolas"
    assert work_create.data["objective_is_standalone"] is True
    assert work_create.messages is None
    generate.assert_not_awaited()
    assert created_work in added
    assert visible_text(created_work.data["_original_demand"]) == turn.objective
    timing = created_work.data["_startup_timing"]
    enqueued = datetime.fromisoformat(timing["enqueued_at"])
    assert enqueued <= datetime.now(timezone.utc)
    link = next(item for item in added if isinstance(item, ConversationWorkLink))
    assert link.round_id == turn.round_id
    assert link.work_id == created_work.id


@pytest.mark.asyncio
async def test_admission_amends_the_same_current_deliverable(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    turn = _turn()
    work = _work(
        paused=True,
        data={"pause_reasons": ["await"]},
    )
    amendment = SimpleNamespace(id=uuid4(), applied_at=datetime.now(timezone.utc))
    amend = AsyncMock(
        return_value=amendment_service.WorkAmendmentResult(
            work=work,
            amendment=amendment,
            created=True,
            interrupted=False,
        )
    )
    monkeypatch.setattr(conversation_mcp, "_visible_work", AsyncMock(return_value=work))
    monkeypatch.setattr(amendment_service, "amend_work", amend)
    monkeypatch.setattr(
        "app.work.operational_state.inspect_operational_state",
        AsyncMock(
            return_value={
                "operational_state": "WAITING",
                "resume_phase": "DISPATCH",
                "pause_reasons": ["await"],
                "waits": [],
                "amendable": True,
                "amend_blocker": None,
            }
        ),
    )
    ctx = McpToolContext(
        agent_id=7,
        runtime="internal",
        resources={"conversation_turn": turn},
    )

    result = await conversation_mcp.work_submit(
        ctx,
        label="Rapport",
        objective="Ajouter aussi une version PDF.",
        disposition="AMEND_CURRENT",
        target_work_id=str(work.id),
        expected_revision=4,
        reason="Même livrable.",
    )

    assert result["created"] is False
    assert result["amended"] is True
    assert result["action"] == "AMEND_CURRENT"
    amend.assert_awaited_once()


@pytest.mark.asyncio
async def test_cross_conversation_amendment_returns_conflict_without_creation(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    turn = _turn()
    work = _work(message_group_id="another-room")
    monkeypatch.setattr(conversation_mcp, "_visible_work", AsyncMock(return_value=work))
    create = AsyncMock(
        return_value={
            "created": True,
            "amended": False,
            "action": "CREATE_NEW",
            "queued": True,
        }
    )
    monkeypatch.setattr(conversation_mcp, "_create_conversation_work", create)
    ctx = McpToolContext(
        agent_id=7,
        runtime="internal",
        resources={"conversation_turn": turn},
    )

    result = await conversation_mcp.work_submit(
        ctx,
        label="Rapport",
        objective="Ajouter une version PDF.",
        disposition="AMEND_CURRENT",
        target_work_id=str(work.id),
        expected_revision=4,
    )

    assert result["created"] is False
    assert result["action"] == "CONFLICT"
    create.assert_not_awaited()
    assert result["conflict"] == (
        "amendment_target_outside_conversation"
    )


@pytest.mark.asyncio
async def test_incomplete_amendment_returns_conflict_without_creation(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    turn = _turn()
    create = AsyncMock(
        return_value={
            "created": True,
            "amended": False,
            "action": "CREATE_NEW",
            "queued": True,
        }
    )
    monkeypatch.setattr(conversation_mcp, "_create_conversation_work", create)
    ctx = McpToolContext(
        agent_id=7,
        runtime="internal",
        resources={"conversation_turn": turn},
    )

    result = await conversation_mcp.work_submit(
        ctx,
        label="Rapport",
        objective="Changer le modèle.",
        disposition="AMEND_QUEUED",
        target_work_id=str(uuid4()),
    )

    assert result["created"] is False
    assert result["action"] == "CONFLICT"
    create.assert_not_awaited()
    assert result["conflict"] == (
        "incomplete_amendment_target"
    )


@pytest.mark.asyncio
async def test_queued_work_amendment_is_normalized_after_agent_slot_changes(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    turn = _turn()
    work = _work(status=WorkStatus.CREATE)
    amendment = SimpleNamespace(id=uuid4(), applied_at=datetime.now(timezone.utc))
    amend = AsyncMock(
        return_value=amendment_service.WorkAmendmentResult(
            work=work,
            amendment=amendment,
            created=True,
            interrupted=False,
        )
    )
    monkeypatch.setattr(conversation_mcp, "_visible_work", AsyncMock(return_value=work))
    monkeypatch.setattr(amendment_service, "amend_work", amend)
    monkeypatch.setattr(
        "app.work.operational_state.inspect_operational_state",
        AsyncMock(
            return_value={
                "operational_state": "QUEUED",
                "resume_phase": "CREATE",
                "pause_reasons": [],
                "waits": [],
                "amendable": True,
                "amend_blocker": None,
            }
        ),
    )
    ctx = McpToolContext(
        agent_id=7,
        runtime="internal",
        resources={"conversation_turn": turn},
    )

    result = await conversation_mcp.work_submit(
        ctx,
        objective="Ajouter aussi une version PDF.",
        disposition="AMEND_CURRENT",
        target_work_id=str(work.id),
        expected_revision=4,
    )

    assert result["amended"] is True
    assert result["action"] == "AMEND_QUEUED"
    assert result["requested_action"] == "AMEND_CURRENT"
    assert amend.await_args.kwargs["disposition"] == "AMEND_QUEUED"


@pytest.mark.asyncio
@pytest.mark.parametrize("during_write", [False, True])
async def test_unavailable_amendment_requires_explicit_creation_for_new_work(
    monkeypatch: pytest.MonkeyPatch,
    during_write: bool,
) -> None:
    turn = _turn()
    work = _work(plan={"steps": [{"label": "Already running"}]})
    create = AsyncMock(
        return_value={
            "created": True,
            "amended": False,
            "action": "CREATE_NEW",
            "queued": True,
        }
    )
    monkeypatch.setattr(conversation_mcp, "_visible_work", AsyncMock(return_value=work))
    monkeypatch.setattr(conversation_mcp, "_create_conversation_work", create)
    monkeypatch.setattr(
        "app.work.operational_state.inspect_operational_state",
        AsyncMock(
            return_value={
                "operational_state": "RUNNING",
                "resume_phase": "PLAN",
                "pause_reasons": [],
                "waits": [],
                "amendable": during_write,
                "amend_blocker": "A work item with a materialized plan cannot be amended safely.",
            }
        ),
    )
    if during_write:
        from app.work.work_service import WorkEditConflict

        monkeypatch.setattr(amendment_service, "amend_work", AsyncMock(
            side_effect=WorkEditConflict("Work changed before the locked amendment."),
        ))
        monkeypatch.setattr(conversation_mcp, "get_db", lambda: SimpleNamespace(commit=AsyncMock()))
    ctx = McpToolContext(
        agent_id=7,
        runtime="internal",
        resources={"conversation_turn": turn},
    )

    result = await conversation_mcp.work_submit(
        ctx,
        objective="Produire aussi un autre livrable indépendant.",
        disposition="AMEND_CURRENT",
        target_work_id=str(work.id),
        expected_revision=4,
    )

    assert result["created"] is False
    assert result["action"] == "CONFLICT"
    assert result["conflict"] == "amendment_no_longer_safe"
    create.assert_not_awaited()

    result = await conversation_mcp.work_submit(
        ctx, objective="Produire un autre livrable indépendant.", disposition="CREATE_NEW",
    )
    assert result["created"] is True
    create.assert_awaited_once()


@pytest.mark.asyncio
@pytest.mark.parametrize("scope", ["agent", "room"])
async def test_scope_change_during_amendment_does_not_leak_the_new_definition(monkeypatch, scope):
    from app.work.work_service import WorkRevisionConflict

    work = _work()
    monkeypatch.setattr(conversation_mcp, "_visible_work", AsyncMock(return_value=work))
    monkeypatch.setattr("app.work.operational_state.inspect_operational_state", AsyncMock(return_value={
        "amendable": True, "operational_state": "QUEUED",
    }))
    async def amend(**kwargs):
        if scope == "agent":
            work.agent_id = 8
        else:
            work.message_group_id = "private-room"
        work.objective = "<p>private transferred content</p>"
        raise WorkRevisionConflict("scope changed")
    monkeypatch.setattr(amendment_service, "amend_work", amend)
    create = AsyncMock()
    monkeypatch.setattr(conversation_mcp, "_create_conversation_work", create)
    ctx = McpToolContext(agent_id=7, runtime="internal", resources={"conversation_turn": _turn()})
    result = await conversation_mcp.work_submit(ctx, objective="Add PDF",
        disposition="AMEND_QUEUED", target_work_id=str(work.id), expected_revision=4)
    assert result["conflict"] == "amendment_target_unavailable"
    assert "private" not in str(result)
    assert "conversation_work_definitions" not in ctx.resources
    create.assert_not_awaited()
