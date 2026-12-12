"""Small, idempotent MCP surface for the conversation control plane."""

from __future__ import annotations

import hashlib
from datetime import datetime, timezone
from typing import Any, Literal, cast
from urllib.parse import parse_qs, urlsplit
from uuid import UUID

from pydantic import StrictInt
from sqlalchemy import func, select
from sqlalchemy.exc import IntegrityError

from app.agent import (
    OBJECTIVE_IS_STANDALONE_DATA_KEY,
    WorkMessage,
    current_message_data,
    get_plan_progress,
)
from app.work import STARTUP_TIMING_DATA_KEY, WorkAdmissionTiming, Work, WorkCreate, WorkStatus, amendment_basis
from app.work.facade import amend_agent_work, agent_work_filter, control_agent_work, delegate_agent_work, inspect_agent_work, stop_agent_work
from app.services import (
    McpToolContext,
    RecoverableToolError,
    mcp_tool,
)
from app.services.contracts import ToolArgumentsRejectedError, ToolPermissionRejectedError
from core.database import get_db
from core.util import repair_html_structure, visible_text

from .contracts import ConversationTurn
from .document_display import can_display_conversation_document, display_conversation_document
from .repository_display import can_show_repository, show_repository
from .inspection_service import inspect_round
from .models import ConversationProcessLink, ConversationRound, ConversationWorkLink
from .work_objective import PreparedWorkFields, compose_work_objective, generate_work_fields, source_request_html
from .preparation import ConversationSuperseded, run_preparation
from .process_admission import ProcessLaunchRejected, admit_process_launch
from .process_inputs import conversation_participant_user, prepare_process_inputs, mark_preparation_launched, preparation_key, process_requester_user


_WORK_RESOURCE_PREFIX = "galaris://work/"


def _work_resource_uri(work_id: object) -> str:
    raw = str(work_id).strip()
    return raw if raw.startswith(_WORK_RESOURCE_PREFIX) else f"{_WORK_RESOURCE_PREFIX}{raw}"


def _work_uuid(value: str) -> UUID:
    raw = value.strip().removeprefix(_WORK_RESOURCE_PREFIX)
    try:
        return UUID(raw)
    except ValueError as exc:
        raise ValueError("work_id must be a canonical Work URI or UUID") from exc


def _turn(ctx: McpToolContext) -> ConversationTurn:
    value = ctx.resource("conversation_turn")
    if not isinstance(value, ConversationTurn):
        raise RuntimeError("Conversation tool called outside a conversation round.")
    return value


async def _fresh(ctx: McpToolContext, *, before_effect: bool = True) -> ConversationTurn:
    turn = _turn(ctx)
    if not before_effect:
        if turn.should_interrupt is not None and await turn.should_interrupt():
            raise ConversationSuperseded
        return turn
    guard = turn.assert_fresh_before_effect
    if guard is not None and not await guard():
        raise ConversationSuperseded(
            "A newer user message arrived. Do not apply this action; let the next round decide."
        )
    return turn


async def _can_show_document(ctx: McpToolContext) -> bool:
    return await can_display_conversation_document(ctx.resource("conversation_turn"), ctx.agent_id)


def _display_document_id(value: str) -> UUID:
    from core.settings import settings

    reference = value.strip()
    if reference.startswith("document://"):
        return UUID(reference.removeprefix("document://"))
    parsed = urlsplit(reference)
    if parsed.scheme in {"http", "https"} or reference.startswith("/"):
        origin = urlsplit(settings.APP_HOST)
        if (parsed.netloc and (parsed.scheme, parsed.netloc) != (origin.scheme, origin.netloc)
                or parsed.path not in {"/documents", "/memory/documents"} or parsed.fragment):
            raise ValueError("Expected a Galaris document URL, document:// URI or UUID.")
        identifiers = parse_qs(parsed.query).get("document_id", [])
        if len(identifiers) != 1:
            raise ValueError("The document URL must identify exactly one document.")
        reference = identifiers[0]
    return UUID(reference)


@mcp_tool("document", approval="enabled", approval_reason="Governed bounded read or control without a new sensitive effect",

    conversation_policy="short",
    work_enabled=False,
    available_when=_can_show_document,
    description=(
        "Present a relevant existing document in the current internal Chat's document pane. "
        "Pass its document:// URI, UUID or Galaris document URL as document. "
        "Requires document read access; does not change sharing or content. "
        "Returns a display request receipt, not proof that the human viewed the document."
    ),
)
async def document_show(ctx: McpToolContext, document: str) -> dict[str, str]:
    turn = _turn(ctx)
    if turn.agent_id != ctx.agent_id:
        raise PermissionError("Document presentation requires the current internal Chat conversation.")
    identifier = _display_document_id(document)
    from app.file_share import ResourceContext, require_document_source_scope
    await require_document_source_scope(ResourceContext(agent_id=ctx.agent_id, runtime=ctx.runtime),
        f"document://{identifier}")
    await display_conversation_document(turn, identifier)
    return {"status": "requested", "uri": f"document://{identifier}", "room_id": str(turn.room_id)}


@mcp_tool("chat", approval="enabled", approval_reason="Present an authorized existing Git repository without modifying its files",
    conversation_policy="short", work_enabled=True, available_when=can_show_repository,
    description="Present the actual Console Git checkout in the current Chat code pane, before editing it through SSH. Pass a console:// directory or returned galaris://code/<uuid>. Human access still requires an explicit repository grant. Does not clone, save, commit or push. Available to live WorkItems explicitly linked to internal Chat.")
async def chat_repository_show(ctx: McpToolContext, repository: str, file: str | None = None,
                               view: Literal["changes", "files"] = "changes") -> dict[str, str]:
    return await show_repository(ctx, repository, file, view)


def _action_key(kind: str, *values: str) -> str:
    digest = hashlib.sha256("\x1f".join(values).encode()).hexdigest()[:32]
    return f"{kind}:{digest}"


def _effect_scope(turn: ConversationTurn) -> str:
    if turn.origin == "voice":
        return f"conversation_round:{turn.round_id}"
    return f"text:{turn.round_id}"


def _connection_id(turn: ConversationTurn) -> int | None:
    raw = turn.messaging_context.get("connection_id")
    if raw is None or not str(raw).strip():
        return None
    try:
        value = int(str(raw))
    except ValueError:
        return None
    return value if value > 0 else None


def _conversation_work_data(turn: ConversationTurn) -> dict[str, Any]:
    """Build server-owned sender, room and triggering-message metadata."""

    latest: dict[str, Any] = {}
    if turn.messages:
        latest.update(
            WorkMessage.model_validate(turn.messages[-1]).model_dump(mode="json")
        )
        latest.update(current_message_data(turn.messages[-1], language=turn.language))
    room_id = str(turn.messaging_context.get("room_id") or "")
    sender_id = str(
        turn.messaging_context.get("participant_id")
        or latest.get("sender.id")
        or ""
    )
    sender_name = latest.get("sender.display_name")
    latest.update(
        {
            "language": turn.language,
            "connection_id": _connection_id(turn),
            "messenger_connection_id": _connection_id(turn),
            "platform": str(
                turn.messaging_context.get("platform") or "conversation"
            ),
            "group_id": room_id,
            "room_id": room_id,
            "room_locator": turn.messaging_context.get("room_locator"),
            "room_label": turn.messaging_context.get("room_label"),
            "message_type": str(
                turn.messaging_context.get("room_kind")
                or ("voice" if turn.origin == "voice" else "conversation")
            ),
            "user_id": sender_id,
            "sender.id": sender_id,
            "sender.user_id": sender_id,
            "sender.nickname": sender_name,
            "sender.display_name": sender_name,
            "sender.agent_id": latest.get("sender_agent_id"),
            "sender_is_ai": turn.sender_is_ai,
        }
    )
    return latest


async def _turn_lineage(turn: ConversationTurn) -> tuple[UUID | None, UUID | None]:
    """Resolve the latest durable Topic/contact attached to the launching turn."""
    from .facade import current_turn_scope

    return await current_turn_scope(turn)


def _round_id(value: str) -> UUID:
    try:
        return UUID(value.strip())
    except (AttributeError, ValueError) as exc:
        raise ValueError(f"Invalid conversation round UUID: {value}") from exc


def _dispatch_forces(
    mode: Literal["auto", "exec", "plan"],
) -> tuple[Literal["EXEC", "PLAN"] | None, Literal["standard", "high"] | None]:
    """Normalize explicit route controls without choosing ordinary Work effort."""

    route: Literal["EXEC", "PLAN"] | None = None
    if mode == "exec":
        route = "EXEC"
    elif mode == "plan":
        route = "PLAN"
    # Ordinary EXEC admissions leave effort unset.
    return route, "high" if mode == "plan" else None


async def _validate_dispatch_mode(
    turn: ConversationTurn,
    mode: Literal["auto", "exec", "plan"],
) -> None:
    if mode != "plan":
        return
    from app.agent import get_agent_record, resolve_pipeline_policy

    agent = await get_agent_record(turn.agent_id)
    if agent is None:
        raise LookupError(f"Agent {turn.agent_id} not found.")
    policy = resolve_pipeline_policy(getattr(agent, "agent_driver", None))
    if mode == "plan" and not policy.use_planner:
        raise ValueError("plan is unavailable for the selected work item harness")


@mcp_tool("chat", approval='ask', approval_reason='Sensitive trace, content disclosure or remote diagnostic',

    name="chat_round_get", execution_inspection=True,
    description=(
        "Return the complete persisted dataset for one text conversation round by exact UUID: "
        "round and room state, agent identity, canonical messages, attempts, WorkItems created or "
        "amended by the round, linked Processes, complete execution result, and every "
        "correlated LLM call."
    ),
)
async def chat_round_get(
    ctx: McpToolContext,
    *,
    round_id: str,
) -> dict[str, Any]:
    """Inspect one text round within the delegated Services scope."""


    identifier = _round_id(round_id)
    from app.services.facade import service_administration_scope
    scope = await service_administration_scope(ctx.agent_id)
    scope.require_administration()
    payload = await inspect_round(identifier, agent_ids=scope.agent_ids)
    if payload is None:
        raise ValueError(f"Text conversation round not found: {identifier}")
    return payload


def _observe_work_definition(ctx: McpToolContext, work: Work) -> None:
    """Remember only definitions actually returned to this run, never model input."""

    observations = cast(dict[str, tuple[int, str]], ctx.resources.setdefault("conversation_work_definitions", {}))
    observations.pop(str(work.id), None)
    observations[str(work.id)] = (work.revision, amendment_basis(work))
    while len(observations) > 40:
        del observations[next(iter(observations))]


async def _work_dict(
    work: Work, *, progress: dict[str, Any] | None = None
) -> dict[str, Any]:
    from app.work.operational_state import inspect_operational_state
    from app.work.working_set import parse_working_set

    result = work.get_execution_result()
    working_set = parse_working_set(work)
    return {
        "id": str(work.id),
        "resource_uri": _work_resource_uri(work.id),
        "label": work.label,
        "status": work.status.value,
        "paused": work.paused,
        "revision": work.revision,
        "progress": progress,
        "last_error": str(work.last_error or "")[:1_000],
        "result": str(result.result or "")[:6_000] if result is not None else "",
        "updated_at": str(work.updated_at or ""),
        "objective": str(work.objective or "")[:2_000],
        "objective_truncated": len(str(work.objective or "")) > 2_000,
        "working_set": [
            {
                "resource_type": resource.resource_type,
                "role": resource.role,
                "reference": resource.reference,
                "label": resource.label,
                "revision": resource.revision,
                "state": resource.state,
            }
            for resource in working_set.active()[:25]
        ],
        **(await inspect_operational_state(work)),
    }


async def _work_summary_dict(work: Work) -> dict[str, Any]:
    """Return the bounded work-list projection; full results require status by UUID."""

    item = await _work_dict(work)
    item.pop("result", None)
    objective = str(item.get("objective") or "")
    item["objective"] = objective[:500]
    item["objective_truncated"] = len(str(work.objective or "")) > 500
    item["last_error"] = str(item.get("last_error") or "")[:500]
    item["working_set"] = list(item.get("working_set") or [])[:10]
    return item


async def _visible_work(ctx: McpToolContext, raw_id: str, *, manage: bool = True, lock: bool = False) -> Work:
    if _turn(ctx).agent_id != ctx.agent_id:
        raise PermissionError("Work access requires the current conversation agent.")
    work_id = _work_uuid(raw_id)
    query = select(Work).where(Work.id == work_id, Work.deleted_at.is_(None),
        await agent_work_filter(ctx.agent_id, manage=manage)).execution_options(populate_existing=True)
    if lock:
        query = query.with_for_update().execution_options(populate_existing=True)
    work = await get_db().scalar(Work.histo_filter(query))
    if work is None:
        raise ValueError("Work not found for this agent.")
    return work


async def _existing_admitted_work(
    turn: ConversationTurn, action_key: str
) -> Work | None:
    """Return the work item already created for one idempotent conversation action."""

    if turn.origin == "text":
        existing = await get_db().scalar(
            select(ConversationWorkLink).where(
                ConversationWorkLink.round_id == turn.round_id,
                ConversationWorkLink.action_key == action_key,
            )
        )
        if existing is None:
            return None
        work = await get_db().get(Work, existing.work_id)
        if work is None:
            raise RuntimeError("The work item linked to this conversation no longer exists.")
        return work

    return await get_db().scalar(
        Work.histo_filter(
            select(Work).where(
                Work.agent_id == turn.agent_id,
                Work.data["conversation_effect_scope"].as_string()
                == _effect_scope(turn),
                Work.data["conversation_action_key"].as_string() == action_key,
            )
        )
    )


async def _creation_result(
    work: Work,
    *,
    created: bool,
    requested_disposition: str,
    fallback_reason: str | None,
) -> dict[str, Any]:
    payload = await _work_dict(work)
    return {
        "created": created,
        "amended": False,
        "action": "REPLACE" if requested_disposition == "REPLACE" else "CREATE_NEW",
        "requested_action": requested_disposition,
        "queued": payload.get("operational_state") == "QUEUED",
        **(
            {
                "admission_fallback": True,
                "admission_fallback_reason": fallback_reason,
            }
            if fallback_reason is not None
            else {}
        ),
        **payload,
    }


async def _create_conversation_work(
    turn: ConversationTurn,
    *,
    clean_label: str,
    clean_objective: str,
    normalized_effort: Literal["standard", "high"],
    action_key: str,
    requested_disposition: str,
    fallback_reason: str | None = None,
    forced_route: Literal["EXEC", "PLAN"] | None = None,
    forced_effort: Literal["standard", "high"] | None = None,
    auto_approve: bool = False,
    replace_target: tuple[UUID, int] | None = None,
    prepared_fields: PreparedWorkFields | None = None,
    admission_timing: WorkAdmissionTiming | None = None,
    project_task_uri: str | None = None,
) -> dict[str, Any]:
    """Create an idempotent root work item that the scheduler may safely keep queued."""

    if project_task_uri is not None:
        # A concurrent replay must see the committed conversation link before
        # attempting its own admission, including on the voice path.
        await get_db().execute(select(func.pg_advisory_xact_lock(185211, 1)))
    existing = await _existing_admitted_work(turn, action_key)
    if existing is not None:
        if project_task_uri is not None:
            from app.work.facade import admit_project_work
            await admit_project_work(existing, project_task_uri, agent_id=turn.agent_id, replay=True)
        return await _creation_result(
            existing,
            created=False,
            requested_disposition=requested_disposition,
            fallback_reason=fallback_reason,
        )

    timing = admission_timing or WorkAdmissionTiming()
    fields = prepared_fields or PreparedWorkFields(clean_label, clean_objective, 0.0)
    guard = turn.assert_fresh_before_effect
    if guard is not None and not await guard():
        raise ConversationSuperseded(
            "A newer user message arrived before Work admission. "
            "Do not create this work item; let the next round decide."
        )

    topic_id, contact_memory_item_id = await _turn_lineage(turn)
    latest_message = _conversation_work_data(turn)
    current_message_id = str(
        latest_message.get("external_message_id")
        or latest_message.get("id")
        or latest_message.get("messenger_message_id")
        or ""
    )
    from app.work import work_service

    work = work_service.build(
        WorkCreate(
            label=fields.label,
            objective=(clean_objective if prepared_fields is None else compose_work_objective(turn, fields.objective)),
            status=WorkStatus.CREATE,
            cost=fields.cost,
            effort=normalized_effort,
            forced_route=forced_route,
            forced_effort=forced_effort,
            reasoning_effort_override=turn.reasoning_effort_override,
            auto_approve=auto_approve,
            agent_id=turn.agent_id,
            messenger_connection_id=_connection_id(turn),
            message_platform=str(
                turn.messaging_context.get("platform") or "conversation"
            ),
            message_group_id=str(turn.messaging_context["room_id"]),
            data={
                "origin": (
                    "voice_conversation" if turn.origin == "voice" else "conversation"
                ),
                "conversation_effect_scope": _effect_scope(turn),
                "conversation_action_key": action_key,
                "conversation_requested_disposition": requested_disposition,
                OBJECTIVE_IS_STANDALONE_DATA_KEY: True,
                **(
                    {"conversation_admission_fallback": fallback_reason}
                    if fallback_reason is not None
                    else {}
                ),
                **latest_message,
                "message_id": current_message_id,
                "conversation_round_id": str(turn.round_id),
            },
            messages=None,
        )
    )
    work.topic_id = topic_id
    if project_task_uri is not None:
        from app.work.facade import admit_project_work
        await admit_project_work(work, project_task_uri, agent_id=turn.agent_id)
    work.contact_memory_item_id = contact_memory_item_id
    round_ = await get_db().get(ConversationRound, turn.round_id)
    work.requester_user_id = round_.requester_user_id if round_ is not None else None
    # Observe enqueue immediately before persistence; do not use transaction-time
    # created_at or add a post-commit write that could race the scheduler.
    timing.enqueued_at = datetime.now(timezone.utc)
    work.data = {
        **(work.data or {}),
        "_original_demand": source_request_html(turn),
        "_resolved_write_targets": [binding.model_dump(mode="json") for binding in fields.write_targets],
        STARTUP_TIMING_DATA_KEY: timing.model_dump(mode="json", exclude_none=True),
    }
    created = True
    from app.work import initialize_scope
    source_collection = "voice" if turn.origin == "voice" else "text"
    await initialize_scope(work, source_reference=f"galaris://{source_collection}/{turn.round_id}",
                           resolved_write_targets=tuple(binding.target for binding in fields.write_targets))
    if replace_target is not None:
        from app.work import prepare_replacement
        prepared = await prepare_replacement(work, predecessor_id=replace_target[0],
            expected_revision=replace_target[1], action_key=action_key, coordinate_descendants=True)
        created = prepared is work
        work = prepared
    get_db().add(work)
    await get_db().flush()
    if turn.origin == "text":
        get_db().add(
            ConversationWorkLink(
                round_id=turn.round_id,
                work_id=work.id,
                action_key=action_key,
                notification_work_attempt_count=0,
            )
        )
    await get_db().commit()
    await get_db().refresh(work)
    if replace_target is not None and created:
        predecessor = await get_db().get(Work, replace_target[0])
        if predecessor is not None:
            await work_service.publish_updated(predecessor)
    await work_service.publish_created(work)
    from app.work.runner import go_next

    # A wake-up only asks the scheduler to reconsider the durable queue. Its per-agent lease
    # rules leave this work item in CREATE while another work item for the same agent is running.
    go_next(work.id)
    return await _creation_result(
        work,
        created=created,
        requested_disposition=requested_disposition,
        fallback_reason=fallback_reason,
    )


def _ignored_work_run_arguments(ctx: McpToolContext, arguments: dict[str, Any]) -> tuple[str, ...]:
    if not ctx.conversation_only:
        if arguments.get("disposition") in {"AMEND_CURRENT", "AMEND_QUEUED"}:
            return ("effort", "document_access", "mode", "label")
        return ()
    if arguments.get("disposition", "CREATE_NEW") == "CREATE_NEW":
        return ("effort", "document_access", "target_work_id", "expected_revision", "reason")
    return ("effort", "document_access")


def _validate_work_run_arguments(ctx: McpToolContext, arguments: dict[str, Any]) -> None:
    agent_id = arguments["agent_id"]
    if arguments.get("project_task_uri") is not None:
        if not ctx.conversation_only or arguments["disposition"] != "CREATE_NEW":
            raise ToolArgumentsRejectedError("Only a new conversation Work accepts project_task_uri. Delegation inherits it.")
        from app.work.facade import project_task_number
        try:
            project_task_number(arguments["project_task_uri"])
        except ValueError as exc:
            raise ToolArgumentsRejectedError(str(exc)) from exc
    if not ctx.conversation_only and arguments["disposition"] in {"AMEND_CURRENT", "AMEND_QUEUED"}:
        target = arguments["target_work_id"]
        revision = arguments["expected_revision"]
        if agent_id is not None or not target or revision is None or revision < 1:
            raise ToolArgumentsRejectedError("To amend an existing Work, omit agent_id and pass its URI and current positive revision.")
        try:
            _work_uuid(target)
        except ValueError as exc:
            raise ToolArgumentsRejectedError(str(exc)) from exc
        if not arguments["objective"].strip():
            raise ToolArgumentsRejectedError("An amendment instruction is required.")
        return
    if agent_id is None and not ctx.conversation_only:
        raise ToolArgumentsRejectedError("Omit agent_id only when submitting work from a conversation.")
    if agent_id is not None and ctx.conversation_only:
        raise ToolArgumentsRejectedError("Omit agent_id in conversation. A running Work can delegate to another agent.")
    if agent_id is None:
        if arguments["mode"] not in (None, "auto", "exec", "plan"):
            raise ToolArgumentsRejectedError("Conversation mode must be auto, exec or plan.")
        if not arguments["objective"].strip():
            raise ToolArgumentsRejectedError("objective is required")
    else:
        if arguments["disposition"] != "CREATE_NEW" or any(
            arguments[key] is not None for key in ("target_work_id", "expected_revision", "reason")
        ):
            raise ToolArgumentsRejectedError("Do not pass amendment or replacement arguments when delegating a new Work.")
        if not arguments["label"].strip():
            raise ToolArgumentsRejectedError("A delegated Work requires a label.")


@mcp_tool("work", approval="enabled", approval_reason="Admits background work or delegates a work item within the caller's scope",
    name="work_run",
    conversation_policy="deferred",
    ignored_arguments=_ignored_work_run_arguments,
    validate_arguments=_validate_work_run_arguments,
    description=(
        "In conversation, omit agent_id, effort and document_access to submit background work to the current agent. Compare recent "
        "WorkItems before choosing a disposition. Use CREATE_NEW for an independently verifiable outcome or "
        "a new approach after failure. AMEND_CURRENT or AMEND_QUEUED require the same primary target "
        "and success criteria, target_work_id and expected_revision. If children are active, an amendment "
        "may be recorded for the next synthesis. An amendment conflict creates no Work. Use REPLACE "
        "only when explicitly requested, with target_work_id and expected_revision. The successor waits "
        "for confirmed stop. Ask if the relationship is ambiguous. Supply a self-contained objective with "
        "the relevant context and known resource references. The original conversation request is preserved. "
        "The dispatcher selects effort. Use mode=plan only on explicit request. Return immediately and "
        "share the work item URI only when asked. For CREATE_NEW in conversation, optionally pass "
        "project_task_uri=galaris://project_task/<number> to link an editable project task. "
        "During Work execution, specify another agent_id and a label to delegate a child work item. Write "
        "objective as a rich-text HTML instruction. The parent resumes with the child result. Effort "
        "and document_access apply to delegation. Share referenced documents with the required access first. "
        "To change an authorized existing Work, including one you delegated, omit agent_id and use AMEND_CURRENT "
        "or AMEND_QUEUED with its exact URI, current revision and the additional instruction in objective."
    ),
)
async def work_run(
    ctx: McpToolContext,
    *,
    objective: str,
    agent_id: int | None = None,
    label: str = "",
    effort: str | None = None,
    mode: str | None = None,
    document_access: Literal["read", "write"] = "read",
    disposition: Literal["CREATE_NEW", "AMEND_CURRENT", "AMEND_QUEUED", "REPLACE"] = "CREATE_NEW",
    target_work_id: str | None = None,
    expected_revision: int | None = None,
    reason: str | None = None,
    project_task_uri: str | None = None,
) -> dict[str, Any] | str:
    _validate_work_run_arguments(ctx, {
        "agent_id": agent_id, "effort": effort, "document_access": document_access, "mode": mode,
        "objective": objective, "disposition": disposition, "target_work_id": target_work_id,
        "expected_revision": expected_revision, "reason": reason, "label": label,
        "project_task_uri": project_task_uri,
    })
    if not ctx.conversation_only and disposition in {"AMEND_CURRENT", "AMEND_QUEUED"}:
        assert target_work_id is not None and expected_revision is not None
        try:
            return await amend_agent_work(ctx, target_work_id, expected_revision=expected_revision,
                                          objective=objective, disposition=disposition, reason=reason)
        except PermissionError as exc:
            raise ToolPermissionRejectedError(str(exc)) from exc
    if agent_id is None:
        return await work_submit(
            ctx, objective=objective, label=label, mode=cast(Literal["auto", "exec", "plan"], mode or "auto"),
            disposition=disposition,
            target_work_id=target_work_id, expected_revision=expected_revision, reason=reason,
            project_task_uri=project_task_uri,
        )
    try:
        return await delegate_agent_work(
            ctx, agent_id, label, repair_html_structure(objective), effort, mode, document_access,
        )
    except PermissionError as exc:
        raise ToolPermissionRejectedError(str(exc)) from exc


async def work_submit(
    ctx: McpToolContext,
    *,
    objective: str,
    label: str = "",
    mode: Literal["auto", "exec", "plan"] = "auto",
    disposition: Literal["CREATE_NEW", "AMEND_CURRENT", "AMEND_QUEUED", "REPLACE"] = "CREATE_NEW",
    target_work_id: str | None = None,
    expected_revision: int | None = None,
    reason: str | None = None,
    project_task_uri: str | None = None,
) -> dict[str, Any]:
    turn = await _fresh(ctx, before_effect=False)
    if turn.agent_id != ctx.agent_id:
        raise PermissionError("Work admission requires the current conversation agent.")
    submitted_objective = objective.strip()
    if not submitted_objective:
        raise ValueError("objective is required")
    # Keep the submitted values for replay identity. Display and persistence
    # use the repaired fragment instead.
    supplied_label = " ".join(label.split())[:400]
    identity_label = supplied_label or submitted_objective[:120]
    clean_objective, clean_label = submitted_objective, supplied_label
    if disposition in {"CREATE_NEW", "REPLACE"}:
        clean_objective = repair_html_structure(submitted_objective)
        if not clean_objective:
            raise ValueError("objective is required")
        clean_label = supplied_label or " ".join(visible_text(clean_objective).split())[:120] or identity_label
    forced_route, forced_effort = _dispatch_forces(mode)
    normalized_effort: Literal["standard", "high"] = forced_effort or "standard"
    await _validate_dispatch_mode(turn, mode)

    clean_target = str(target_work_id or "").strip()
    if disposition == "REPLACE":
        from app.work.work_service import WorkEditConflict, WorkRevisionConflict
        if not clean_target or expected_revision is None:
            return {"created": False, "action": "CONFLICT", "conflict": "incomplete_replacement_target"}
        unavailable = {"created": False, "action": "CONFLICT", "conflict": "replacement_unavailable",
                       "next_action": "Re-read the target and its dependencies before choosing an action."}
        try:
            target = await _visible_work(ctx, clean_target)
        except ValueError:
            return unavailable
        if (target.messenger_connection_id != _connection_id(turn)
            or str(target.message_group_id or "") != str(turn.messaging_context.get("room_id") or "")):
            return unavailable
        try:
            return await _create_conversation_work(
                turn, clean_label=clean_label, clean_objective=clean_objective,
                normalized_effort=normalized_effort,
                action_key=_action_key("replace", str(target.id), submitted_objective),
                requested_disposition=disposition, forced_route=forced_route,
                forced_effort=forced_effort, replace_target=(target.id, expected_revision),
            )
        except (WorkEditConflict, WorkRevisionConflict):
            await get_db().rollback()
            return unavailable
    if disposition != "CREATE_NEW":
        requested_revision = expected_revision
        action_key = _action_key(
            "amend", disposition, clean_target, submitted_objective, str(reason or "")
        )
        conflict_reason: str | None = None
        work: Work | None = None
        if not clean_target or requested_revision is None:
            conflict_reason = "incomplete_amendment_target"
        else:
            try:
                work = await _visible_work(ctx, clean_target)
            except ValueError:
                conflict_reason = "amendment_target_unavailable"

        if work is not None and requested_revision is not None:
            turn_connection_id = _connection_id(turn)
            turn_room_id = str(turn.messaging_context.get("room_id") or "")
            if work.parent_id is not None:
                conflict_reason = "amendment_target_is_not_root"
            elif (
                work.messenger_connection_id != turn_connection_id
                or str(work.message_group_id or "") != turn_room_id
            ):
                conflict_reason = "amendment_target_outside_conversation"
            else:
                from app.work.operational_state import inspect_operational_state

                operational = await inspect_operational_state(work)
                # A known definition may tolerate progress writes; unknown or changed
                # definitions remain strict. Only use the server's frozen projection.
                expected_basis = next((
                    str(item["amendment_basis"])
                    for item in turn.linked_work
                    if item.get("work_id") == str(work.id)
                    and item.get("revision") == requested_revision
                    and item.get("amendment_basis")
                ), None)
                observations = cast(dict[str, tuple[int, str]], ctx.resources.get("conversation_work_definitions", {}))
                observed = observations.get(str(work.id))
                if observed is not None and observed[0] == requested_revision:
                    expected_basis = observed[1]
                if not operational["amendable"] and work.revision == requested_revision:
                    conflict_reason = "amendment_no_longer_safe"
                else:
                    effective_disposition: Literal["AMEND_CURRENT", "AMEND_QUEUED"] = (
                        "AMEND_QUEUED"
                        if operational["operational_state"] == "QUEUED"
                        else "AMEND_CURRENT"
                    )
                    from app.work.amendment_service import amend_work
                    from app.work.work_service import WorkEditConflict, WorkRevisionConflict

                    try:
                        await _fresh(ctx)
                        amended = await amend_work(
                            work_id=work.id,
                            expected_revision=requested_revision,
                            instruction=submitted_objective,
                            disposition=effective_disposition,
                            reason=reason,
                            source_kind=(
                                "conversation_round"
                                if turn.origin == "text"
                                else "voice_turn"
                            ),
                            source_id=_effect_scope(turn),
                            idempotency_key=action_key,
                            expected_basis=expected_basis,
                            normalize_disposition=True,
                        )
                    except WorkRevisionConflict:
                        if (
                            work.agent_id != ctx.agent_id
                            or work.messenger_connection_id != turn_connection_id
                            or str(work.message_group_id or "") != turn_room_id
                        ):
                            # The locked refresh may have discovered a scope transfer.
                            # Do not expose its new definition in the conflict response.
                            return {
                                "created": False, "amended": False, "action": "CONFLICT",
                                "requested_action": disposition,
                                "conflict": "amendment_target_unavailable",
                                "next_action": "Re-read the work items in this conversation before choosing an action.",
                            }
                        _observe_work_definition(ctx, work)
                        return {
                            "created": False,
                            "amended": False,
                            "action": "CONFLICT",
                            "requested_action": disposition,
                            "conflict": "amendment_revision_changed",
                            "next_action": "Re-read this work item and reassess the amendment. Use CREATE_NEW only for an independently requested outcome.",
                            **(await _work_dict(work)),
                        }
                    except WorkEditConflict:
                        conflict_reason = "amendment_no_longer_safe"
                        # Release the rejected target's lock before the next decision.
                        await get_db().commit()
                    else:
                        return {
                            "created": False,
                            "amended": amended.created,
                            "action": getattr(amended.amendment, "disposition", effective_disposition),
                            "requested_action": disposition,
                            "amendment_id": str(amended.amendment.id),
                            "interrupted": amended.interrupted,
                            "deferred": amended.deferred,
                            "applied_at": amended.amendment.applied_at.isoformat() if amended.amendment.applied_at else None,
                            **(await _work_dict(amended.work)),
                        }

        return {
            "created": False,
            "amended": False,
            "action": "CONFLICT",
            "requested_action": disposition,
            "conflict": conflict_reason or "amendment_unavailable",
            "next_action": "Re-read the work items in this conversation and reassess the requested action.",
        }

    # Preserve the historical creation identity so an in-flight retry remains idempotent
    # across deployments that introduced admission dispositions.
    action_key = (
        _action_key("submit", identity_label, submitted_objective, normalized_effort)
        if mode == "auto"
        else _action_key("submit", identity_label, submitted_objective, mode, "auto")
    )
    if project_task_uri is not None:
        action_key = _action_key("project", action_key, project_task_uri)
    return await _create_conversation_work(
        turn,
        project_task_uri=project_task_uri,
        clean_label=clean_label,
        clean_objective=clean_objective,
        normalized_effort=normalized_effort,
        action_key=action_key,
        requested_disposition=disposition,
        forced_route=forced_route,
        forced_effort=forced_effort,
    )


async def admit_background_work(
    turn: ConversationTurn,
    objective: str,
    *,
    forced_route: Literal["EXEC", "PLAN"] | None = None,
    forced_effort: Literal["standard", "high"] | None = None,
    auto_approve: bool = False,
) -> dict[str, Any]:
    """Admit a direct Work while bypassing the conversation controller LLM."""


    ctx = McpToolContext(
        agent_id=turn.agent_id,
        runtime="internal",
        resources={"conversation_turn": turn},
    )
    fresh_turn = await _fresh(ctx, before_effect=False)
    clean_objective = objective.strip()
    if not clean_objective:
        raise ValueError("objective is required")
    direct_mode: Literal["auto", "exec", "plan"] = "auto"
    if forced_route == "PLAN":
        direct_mode = "plan"
    elif forced_route == "EXEC":
        direct_mode = "exec"
    await _validate_dispatch_mode(fresh_turn, direct_mode)
    normalized_effort = forced_effort or "standard"
    clean_label = clean_objective[:120]
    action_key = _action_key(
        "direct-submit",
        clean_label,
        clean_objective,
        forced_route or "",
        forced_effort or "",
        fresh_turn.reasoning_effort_override or "",
        str(auto_approve),
    )
    existing = await _existing_admitted_work(fresh_turn, action_key)
    if existing is not None:
        return await _creation_result(existing, created=False, requested_disposition="CREATE_NEW", fallback_reason=None)

    # This human Chat command is separate from work_run. Unlike an agent tool
    # call it does not supply an execution brief of its own.
    timing = WorkAdmissionTiming(preparation_started_at=datetime.now(timezone.utc))
    fields = await run_preparation(
        fresh_turn, lambda: generate_work_fields(
            fresh_turn, label_hint=clean_label, objective_hint=clean_objective,
        ),
    )
    timing.preparation_finished_at = datetime.now(timezone.utc)
    return await _create_conversation_work(
        fresh_turn,
        clean_label=clean_label,
        clean_objective=clean_objective,
        normalized_effort=normalized_effort,
        action_key=action_key,
        requested_disposition="CREATE_NEW",
        forced_route=forced_route,
        forced_effort=forced_effort,
        auto_approve=auto_approve,
        prepared_fields=fields,
        admission_timing=timing,
    )


@mcp_tool("work", approval='enabled', approval_reason='Governed bounded read or polling',

    name="work_list",
    conversation_policy="short",
    work_enabled=False,
    effect_policy="read",
    description=(
        "List compact summaries of recent root WorkItems in the current conversation scope, "
        "including their canonical resource_uri, operational state and active resource "
        "references. Use work_get with an exact Work URI for a bounded result."
    ),
)
async def work_list(
    ctx: McpToolContext, *, active_only: bool = False, limit: int = 10
) -> list[dict[str, Any]]:
    turn = _turn(ctx)
    if turn.agent_id != ctx.agent_id:
        raise PermissionError("Work listing requires the current conversation agent.")
    connection_id = _connection_id(turn)
    room_id = str(turn.messaging_context.get("room_id") or "")
    safe_limit = min(max(limit, 1), 20)
    query = Work.histo_filter(
        select(Work)
        .where(
            await agent_work_filter(ctx.agent_id, manage=True),
            Work.deleted_at.is_(None),
            Work.parent_id.is_(None),
            Work.messenger_connection_id == connection_id,
            Work.message_group_id == room_id,
        )
        .order_by(Work.updated_at.desc())
        .limit(safe_limit)
    )
    if active_only:
        query = query.where(Work.status.not_in((WorkStatus.SUCCESS, WorkStatus.ERROR)))
    items: list[dict[str, Any]] = []
    for work in (await get_db().scalars(query)).all():
        item = await _work_summary_dict(work)
        _observe_work_definition(ctx, work)
        item["conversation_scope_match"] = True
        items.append(item)
    return items


@mcp_tool("work", approval="enabled", approval_reason="Governed bounded read or polling",
    name="work_get",
    conversation_policy="short",
    effect_policy="read",
    concurrency_policy="safe",
    description=(
        "Read one visible Work's operational state, waits, progress and bounded result or error. "
        "Pass its exact galaris://work/<uuid> URI. In a conversation, use work_list to find recent "
        "work and work_get to check its state and revision before describing or amending it. "
        "During Work execution, the view also includes work_plan, work_plan_revision and terminal "
        "diagnostics. Use file_read for a complete snapshot."
    ),
)
async def work_get(ctx: McpToolContext, work_id: str) -> dict[str, Any]:
    if not ctx.conversation_only:
        return await inspect_agent_work(ctx, work_id)
    work = await _visible_work(ctx, work_id, manage=False)
    result = await _work_dict(work, progress=await get_plan_progress(work.id))
    _observe_work_definition(ctx, work)
    return result


@mcp_tool("chat", approval="enabled", approval_reason="Governed bounded read or control without a new sensitive effect",

    name="chat_choice_resolve",
    conversation_policy="deferred",
    work_enabled=False,
    description=(
        "Resolve one pending interaction after interpreting the user's free-form reply. "
        "Use only a reference and option_id shown in Pending interactions. Never infer consent "
        "when the user's intent is ambiguous; ask a concise clarification instead. If the user "
        "redirects the work item that requested an approval, deny the obsolete approval before "
        "amending that same Work with work_run without agent_id."
    ),
)
async def chat_choice_resolve(
    ctx: McpToolContext,
    *,
    reference: str,
    option_id: str,
) -> dict[str, Any]:
    """Apply a model-interpreted choice through the canonical interaction handler."""

    turn = await _fresh(ctx)
    if turn.origin != "text":
        raise ToolArgumentsRejectedError("Pending messaging choices can only be resolved from a text round.")
    connection_id = _connection_id(turn)
    service_id_raw = turn.messaging_context.get("service_id")
    room_id = str(turn.messaging_context.get("room_id") or "").strip()
    user_id = str(turn.messaging_context.get("participant_id") or "").strip() or None
    if connection_id is None or not room_id:
        raise ToolArgumentsRejectedError("The conversation has no exact messaging scope.")
    service_id = int(str(service_id_raw)) if service_id_raw is not None else None
    response_text = ""
    if turn.messages:
        response_text = str(turn.messages[-1].get("text") or "")

    from app.messenger import ChoiceRejected, resolve_pending_choice

    try:
        resolution, delivered = await resolve_pending_choice(
            reference=reference,
            option_id=option_id,
            response_text=response_text,
            agent_id=turn.agent_id,
            connection_id=connection_id,
            service_id=service_id,
            room_id=room_id,
            user_id=user_id,
        )
    except ChoiceRejected as exc:
        raise ToolArgumentsRejectedError(str(exc)) from exc
    return {
        "interaction_id": str(resolution.interaction_id),
        "reference": reference.strip().lstrip("#").upper(),
        "kind": resolution.kind,
        "option_id": resolution.option_id,
        "applied": delivered,
        "status": "RESOLVED" if delivered else "PROCESSING",
    }


@mcp_tool("process", approval="enabled", approval_reason="Record the assigned human's response to an existing process request",
    conversation_policy="short", work_enabled=False,
    description='Complete a pending process_human_activity from this human\'s chat reply, including attached files. Use the exact pending reference and ordinary JSON values matching the declared output types, for example output={"age": 27}. The server validates and stores typed values; do not stringify numbers or booleans. When outputs is null for a historical activity, submit a completion summary as {text: summary}. Never guess missing values or select between ambiguous requests; ask for clarification. File values are canonical URIs supplied in the conversation, never bytes or paths. Does not launch another work item or Process.')
async def process_respond(ctx: McpToolContext, *, reference: str,
                                       output: dict[str, Any], typed_values: bool = False) -> dict[str, Any]:
    from .process_interactions import respond_to_process_activity
    return await respond_to_process_activity(await _fresh(ctx), reference, output, typed_values=typed_values)


@mcp_tool("process", approval="enabled", approval_reason="Read this participant's pending process requests",
    conversation_policy="short", work_enabled=False,
    description="Read complete pending process requests and expected output variables for the current conversation participant. Use before interpreting a reply or a file attachment, and page through multiple requests when necessary. Returns no other participant's work.")
async def process_pending(ctx: McpToolContext, *, page: int = 1) -> dict[str, Any]:
    from .process_interactions import pending_process_activities
    return await pending_process_activities(await _fresh(ctx, before_effect=False), page)


async def _mutate_work(ctx: McpToolContext, work_id: str, command: Literal["pause", "stop"]) -> dict[str, Any]:
    await _fresh(ctx)
    work = await _visible_work(ctx, work_id, lock=command == "stop")
    # A stop racing with completion or a manual stop acknowledges the durable
    # terminal state without overwriting its result, cause or revision. Keep the
    # scope/freshness checks and serialize this decision with other Work commands.
    if command == "stop" and work.status in {WorkStatus.SUCCESS, WorkStatus.ERROR}:
        return await _work_dict(work)
    from app.work import work_service

    if command == "pause":
        changed = await work_service.pause_tree(work.id)
    else:
        changed = await work_service.cancel(work.id, work.revision)
    if changed is None:
        raise ValueError("Work not found.")
    return await _work_dict(changed)


@mcp_tool("work", approval="enabled", approval_reason="Pauses a Chat-linked Work within the caller's scope",

    name="work_pause",
    conversation_policy="deferred",
)
async def work_pause(ctx: McpToolContext, *, work_id: str) -> dict[str, Any]:
    """Pause an authorized work item and its unfinished descendants."""
    if not ctx.conversation_only:
        return await control_agent_work(ctx, work_id, command="pause")
    return await _mutate_work(ctx, work_id, "pause")


@mcp_tool("work", approval="enabled", approval_reason="Resumes or retries a Chat-linked Work within the caller's scope",
    name="work_resume",
    conversation_policy="deferred",
    description=(
        "Continue the work item identified by its exact galaris://work/<uuid> URI. The server "
        "releases the caller's manual pause during Work execution. In Chat it can also retry a failed or retryable "
        "blocked Work from its recovery context. Other states are left alone. The action in the receipt is resumed, retried, "
        "or unchanged. Use this when the user requests continuing the same Work. Before retrying "
        "after a failure, assess its cause, partial results, and prior effects. For a different "
        "approach or objective, use work_run with CREATE_NEW."
    ),
)
async def work_resume(ctx: McpToolContext, *, work_id: str) -> dict[str, Any]:
    if not ctx.conversation_only:
        return await control_agent_work(ctx, work_id, command="resume")
    from app.work import work_service
    from app.work.runner import go_next

    await _fresh(ctx)
    work = await _visible_work(ctx, work_id, lock=True)
    changed, action = await work_service.resume_or_retry(work)
    if changed is None:
        raise ValueError("Work not found.")
    if action != "unchanged":
        go_next(changed.id, fast=True)
    return {**(await _work_dict(changed)), "action": action}


@mcp_tool("work", approval="enabled", approval_reason="Stops a work item within the caller's scope",

    name="work_cancel",
    conversation_policy="deferred",
    description=(
        "Stop a work item identified by its exact galaris://work/<uuid> URI. In a conversation, "
        "use this when the user requests cancellation. During a work item, stop an authorized root "
        "or delegated subtree and its unfinished descendants. You cannot stop your own running work or its ancestors. An optional "
        "reason is recorded when stopping from a work item. An already terminal target is left intact."
    ),
)
async def work_cancel(ctx: McpToolContext, work_id: str, reason: str | None = None) -> dict[str, Any]:
    if ctx.conversation_only:
        return await _mutate_work(ctx, work_id, "stop")
    return await stop_agent_work(ctx, work_id=work_id, reason=reason)


@mcp_tool("process", approval="enabled", approval_reason="Prepare the current participant's inputs without launching a Process",
    name="process_prepare", conversation_policy="deferred", work_enabled=False, timeout_seconds=60,
    description=("Prepare or update an assigned Process input dossier before launch. Read the process URI with file_read; search authorized "
        "Memory/files for existing information, pass verified ordinary JSON values in input, and reuse exact file URIs. "
        "An AI assesses the actual human message and known values, proposes searches and asks only for missing fields/files. "
        "The dossier persists across messages for this participant. A requested Process gets one WAITING run without starting activities. Every selected Start input is required "
        "even if nullable; explicit null must be real, never a placeholder. Convert files to the required MIME when possible. "
        "If the definition lists alternative start_events, use the start_event_id requested by the human. Ask which entry when ambiguous. "
        "At status=ready call process_start_conversation with workflow_id and omit input to reuse the validated dossier. "
        "Repeat its start_event_id when supplied. "
        "Cancellation and unrelated messages never launch."))
async def process_prepare(ctx: McpToolContext, workflow_id: str,
                                       input: dict[str, Any] | None = None, typed_values: bool = False,
                                       start_event_id: str | None = None,
                                       actor_assignments: dict[str, StrictInt] | None = None) -> dict[str, Any]:
    turn = await _fresh(ctx, before_effect=False)
    result = await prepare_process_inputs(turn, workflow_id.strip(), input or {}, typed_values=typed_values, assess_complete=True,
        start_event_id=start_event_id, actor_assignments=actor_assignments)
    return result or {"status": "legacy", "instruction": "Inspect this historical/external workflow's own input contract."}


@mcp_tool("process", approval="ask", approval_reason="Mutation, disclosure, paid processing or execution requires one-action approval",

    name="process_start_conversation",
    conversation_policy="deferred",
    work_enabled=False,
    description=(
        "Start an assigned business Process asynchronously, associate it with this conversation, "
        "and return its internal tracking UUID. Use file_read on galaris://processes/runs/<uuid> for progress. Never wait for completion "
        "or expose that ID to the user unless explicitly asked. The server freezes the workflows "
        "and exact inputs requested by the actual current message before the first new launch. "
        "A reply to an activity does not authorize a new run. Retries reuse the same invocation. "
        "input uses ordinary JSON values, including a canonical URI string for a File. "
        "Use typed_values=true only when every value uses an explicit {type, value} envelope. "
        "Use process_prepare to collect every selected input, searching known facts/files first and asking only "
        "for missing ones. An incomplete call returns a preparation dossier and its WAITING run. Complete inputs release that same run. "
        "When all inputs are already known or defaulted, call this tool directly; no separate preparation call is needed. "
        "For a ready dossier, omit input: the server reuses its typed values without loss or resubmission. "
        "If the definition read with file_read lists alternative start_events, supply the start_event_id requested by the human. Repeat the same start_event_id from a preparation or prior run. "
        "Unassigned roles default to this agent and the identified human participant. Supply actor_assignments only for explicit overrides or roles from an actors_required response. "
        "Use occurrence=2 only when THIS SAME human message requests two identical executions; a single 'relaunch it' "
        "in a new message uses occurrence=1 and resolves its workflow/values from actual history."
    ),
)
async def process_start_conversation(
    ctx: McpToolContext,
    *,
    workflow_id: str,
    input: dict[str, Any] | None = None,
    occurrence: int = 1,
    typed_values: bool = False,
    start_event_id: str | None = None,
    actor_assignments: dict[str, StrictInt] | None = None,
) -> dict[str, Any]:
    turn = await _fresh(ctx, before_effect=False)
    clean_workflow = workflow_id.strip()
    if not clean_workflow:
        raise ValueError("workflow_id is required")
    if isinstance(occurrence, bool) or not 1 <= occurrence <= 20:
        raise ProcessLaunchRejected("occurrence must identify an explicitly requested execution from 1 to 20")
    legacy_key = _action_key("process", clean_workflow, repr(sorted((input or {}).items())))
    if turn.origin == "text" and occurrence == 1 and not typed_values and start_event_id is None and not actor_assignments:
        existing = await get_db().scalar(
            select(ConversationProcessLink).where(
                ConversationProcessLink.round_id == turn.round_id,
                ConversationProcessLink.action_key == legacy_key,
            )
        )
        if existing is not None:
            return {
                "created": False,
                "run_id": str(existing.process_run_id),
                "status": "already_linked",
            }

    prepared = await prepare_process_inputs(turn, clean_workflow, input or {}, typed_values=typed_values,
        start_event_id=start_event_id, actor_assignments=actor_assignments)
    if prepared is not None:
        if prepared["status"] != "ready":
            return prepared
        from app.process.facade import plain_launch_inputs
        input = prepared["input"] if typed_values else plain_launch_inputs(prepared["input"])
    draft_scope = prepared.get("origin_round_id") if prepared and prepared.get("prepared") else None
    try:
        action_key = await admit_process_launch(turn, clean_workflow, input or {}, occurrence=occurrence,
            typed_values=typed_values, start_event_id=start_event_id)
    except RecoverableToolError as exc:
        raise ProcessLaunchRejected(str(exc)) from exc
    if turn.origin == "text":
        existing = await get_db().scalar(select(ConversationProcessLink).where(
            ConversationProcessLink.round_id == turn.round_id, ConversationProcessLink.action_key == action_key))
        if existing is not None:
            return {"created": False, "run_id": str(existing.process_run_id), "status": "already_linked"}

    from app.process import process_service

    # Only a manager's authenticated scope can authorize other execution agents.
    # An ordinary participant retains the launcher's existing assigned rights.
    requester_user_id = await process_requester_user(turn)
    await _fresh(ctx)
    key = preparation_key(clean_workflow, start_event_id)
    if prepared and prepared.get("run_id") and occurrence == 1:
        # Match the collector's lock order: dossier, then run. Recheck the
        # accepted values after the model's launch permission has returned.
        origin = await get_db().scalar(select(ConversationRound).where(
            ConversationRound.id == UUID(prepared["origin_round_id"]), ConversationRound.room_id == turn.room_id)
            .with_for_update().execution_options(populate_existing=True))
        dossier = (origin.process_preparations or {}).get(key) if origin else None
        if not isinstance(dossier, dict):
            raise ProcessLaunchRejected("Process input preparation no longer exists")
        from .process_inputs import launch_preparation_context
        current_dossier = await launch_preparation_context(turn, clean_workflow, start_event_id=start_event_id) or {}
        if (current_dossier.get("status") not in {"ready", "launched"}
                or current_dossier.get("values") != prepared["input"]
                or cast(dict[str, object], dossier).get("run_id") != prepared["run_id"]
                or current_dossier.get("origin_round_id") != prepared["origin_round_id"]):
            raise ProcessLaunchRejected("Process input preparation changed; read it again before releasing its waiting run")
        from app.process.facade import start_input_run
        # The dossier already holds canonical typed data, including nested nulls
        # that ordinary JSON cannot type again without losing information.
        try:
            response = await start_input_run(turn.agent_id, UUID(prepared["run_id"]), prepared["input"],
                typed_values=True, requester_user_id=requester_user_id, expected_revision=prepared.get("run_revision"))
        except ValueError as exc:
            raise ProcessLaunchRejected(str(exc)) from exc
        await mark_preparation_launched(turn, clean_workflow, response.run_id, start_event_id=start_event_id)
        await get_db().commit()
        from core import websocket
        await websocket.emit("process_run", "update", {"id": str(response.run_id), "status": response.status}, None)
        return {"created": False, "started": not response.deduplicated, **response.model_dump(mode="json")}
    response = await process_service.start_process(
        agent_id=turn.agent_id,
        workflow_id=clean_workflow,
        input_data=input or {},
        wait_for_completion=False,
        idempotency_key=(f"conversation-preparation:{draft_scope}:{key}:{occurrence}"
            if draft_scope else f"conversation:{_effect_scope(turn)}:{action_key}")[:255],
        work_id=None,
        runtime="internal",
        requester_user_id=requester_user_id,
        external_input=True,
        conversation_user_id=await conversation_participant_user(turn),
        input_origins=({name: {"kind": "agent", "reference": f"galaris://text/{turn.round_id}"}
            for name in prepared.get("provided_names", [])} if prepared and not prepared.get("prepared") else None),
        typed_input=typed_values,
        start_event_id=start_event_id,
        actor_assignments=actor_assignments,
    )
    await mark_preparation_launched(turn, clean_workflow, response.run_id, start_event_id=start_event_id)
    if turn.origin == "text":
        get_db().add(
            ConversationProcessLink(
                round_id=turn.round_id,
                process_run_id=response.run_id,
                action_key=action_key,
            )
        )
    try:
        await get_db().commit()
    except IntegrityError:
        await get_db().rollback()
        # Concurrent identical callers can share the admitted Process run. The
        # canonical engine already deduplicates its invocation before this link.
        existing = await get_db().scalar(select(ConversationProcessLink).where(
            ConversationProcessLink.process_run_id == response.run_id))
        if existing is None or existing.process_run_id != response.run_id:
            raise
        await mark_preparation_launched(turn, clean_workflow, response.run_id, start_event_id=start_event_id)
        await get_db().commit()
        return {"created": False, "run_id": str(existing.process_run_id), "status": "already_linked"}
    return {"created": not response.deduplicated, **response.model_dump(mode="json")}


__all__ = [
    "admit_background_work",
    "chat_choice_resolve",
    "work_list",
    "work_pause",
    "work_resume",
    "work_get",
    "work_cancel",
    "work_run",
    "process_start_conversation",
    "process_prepare",
    "process_respond",
    "process_pending",
]
