"""Native MCP tools for creating, starting, inspecting, and stopping work_items."""

from __future__ import annotations

import hashlib
import json
import re
import time
from datetime import datetime
from functools import partial
from html import unescape
from typing import Annotated, Any, Literal, Optional, cast as type_cast
from uuid import UUID, uuid4

from loguru import logger
from pydantic import Field, SkipValidation
from sqlalchemy import String, cast, func, select, true

from app.agent.contracts import ExecutionEffort, ExecutionResult, ForcedRoute
from app.agent.models import Agent
from app.work.models import Work, WorkAmendment, WorkAttempt, WorkStatus
from app.work.schemas import Work as WorkSchema, WorkCreate, work_outcome
from app.services.mcp_loader import McpToolContext, context_language, mcp_tool
from core.database import get_db
from core.i18n import default_language, is_supported, render_prompt, t
from core.util import as_dict, visible_text
from .access import agent_work_filter, is_peer_delegated_child, require_agent_work_access, require_work_delegation
from app.agent import objective_blocker

_OBJECTIVES_LIMIT = 4_000
_FEEDBACK_LIMIT = 8_000
_FAILURE_REASON_LIMIT = 1_000
_EXECUTION_CONTEXT_KEYS = (
    "run_id",
    "runtime_run_id",
    "runtime_status",
    "driver_code",
    "effort",
    "execution_strategy",
    "model_code",
    "model_name",
    "budget_exhausted",
)
_ACTIVE_STATUSES = (
    WorkStatus.CREATE,
    WorkStatus.DISPATCH,
    WorkStatus.EXEC,
    WorkStatus.PLAN,
)
_TERMINAL_STATUSES = (WorkStatus.SUCCESS, WorkStatus.ERROR)
_STOP_FEEDBACK_LIMIT = 1_000
_INSPECTION_LIMIT_MAX = 100
_WORK_RESOURCE_PREFIX = "galaris://work/"


def _work_resource_uri(work_id: str | UUID) -> str:
    raw = str(work_id).strip()
    return raw if raw.startswith(_WORK_RESOURCE_PREFIX) else f"{_WORK_RESOURCE_PREFIX}{raw}"


def _work_selector(work_id: str | UUID) -> str | UUID:
    if isinstance(work_id, UUID):
        return work_id
    raw = str(work_id).strip()
    return raw.removeprefix(_WORK_RESOURCE_PREFIX)


def _work_language(work: Work | None) -> str:
    """Return a work's durable language or the configured default."""

    data = as_dict(work.data) if work is not None else {}
    raw = str(data.get("language") or "").strip().lower()
    return raw if is_supported(raw) else default_language()


def _message(key: str, language: str, **values: Any) -> str:
    """Render an MCP work message in a supported language."""

    return render_prompt(t(f"work_mcp.{key}", language), **values)


async def inspect_agent_work(
    ctx: McpToolContext,
    work_id: str,
) -> dict[str, Any]:
    """Return the main attributes of a work item."""

    language = await context_language(ctx)
    work = await _resolve_work(work_id, language=language, actor_agent_id=ctx.agent_id)
    if work is None:
        raise PermissionError(_message("work_not_found", language, work_id=work_id))
    await require_agent_work_access(work, ctx.agent_id)
    return await get_work(work.id, language=language)


async def _work_update_preflight(_ctx: McpToolContext, arguments: dict[str, Any]) -> dict[str, Any]:
    # A full replacement has the same approval arguments as before merge was added.
    if arguments.get("merge") is False:
        arguments.pop("merge")
    return {}


@mcp_tool("work", name="work_update", approval="enabled",
    approval_reason="Record bounded progress on the executing agent's own Work",
    authorization_preflight=_work_update_preflight,
    description=(
        'Save progress on your current work item. For example, pass plan={"key":"research","state":"done"}. '
        "Reuse the milestone key and send only changed fields. A new milestone can include a label. "
        "States are pending, doing, done, blocked and skipped for optional milestones. "
        "Add observation for a verified result or blocker and next_action when useful. "
        "Use plan.milestones for several changes. Simple work_items need no plan. "
        "Check the returned work_plan to see what was recorded."
    ), effect_policy="idempotent", concurrency_policy="exclusive")
async def mcp_work_update(
    ctx: McpToolContext,
    plan: Annotated[SkipValidation[dict[str, Any] | None], Field(
        description="A milestone change or a list under milestones.",
    )] = None,
    expected_revision: Annotated[int | None, Field(description="Only for intentional plan replacement or version checks.")] = None,
    revision_reason: str = "",
    next_action: Annotated[str | None, Field(description="Alias for plan.next_action.")] = None,
    merge: bool = False,
) -> dict[str, object]:
    from .work_tracking import update_work_plan

    if plan is not None and not isinstance(type_cast(object, plan), dict):
        return {"status": "unchanged", "notes": ["Pass a plan object with a milestone key or a milestones list."]}
    draft = dict(plan or {})
    if next_action is not None:
        draft.setdefault("next_action", next_action)
    return await update_work_plan(ctx, draft, expected_revision=expected_revision,
                                  revision_reason=revision_reason, merge=merge)


async def mcp_work(ctx: McpToolContext, work_id: str) -> str:
    """Return the complete JSON representation of a work item."""

    language = await context_language(ctx)
    work = await _resolve_work(work_id, language=language, actor_agent_id=ctx.agent_id)
    if work is None:
        raise PermissionError(_message("work_not_found", language, work_id=work_id))
    await require_agent_work_access(work, ctx.agent_id)
    payload = await inspect_work(work.id, language=language)
    return json.dumps(payload, ensure_ascii=False)


async def mcp_work_items(
    ctx: McpToolContext,
    date_debut: datetime,
    date_fin: datetime,
    limit: int = 20,
) -> str:
    """Return work previews in an inclusive datetime range as JSON text."""

    payload = await inspect_work_items(date_debut, date_fin, limit=limit, actor_agent_id=ctx.agent_id)
    return json.dumps(payload, ensure_ascii=False)


async def mcp_list_running_work_items(
    ctx: McpToolContext,
    limit: int = 20,
) -> list[dict[str, Any]]:
    """List active root work_items, excluding the current work item and its plan root."""

    return await list_running_work_items(ctx, limit=limit)


async def mcp_list_paused_work_items(
    ctx: McpToolContext,
    limit: int = 20,
) -> list[dict[str, Any]]:
    """List paused root work_items."""

    return await list_paused_work_items(ctx, limit=limit)


async def mcp_run_work(
    ctx: McpToolContext,
    agent_id: int,
    label: str,
    objective: str,
    effort: str | None = None,
    mode: str | None = None,
    document_access: Literal["read", "write"] = "read",
) -> str:
    """Create an AI work for an agent and return its canonical resource URI."""
    from app.work.runner import go_next

    if agent_id == ctx.agent_id:
        language = await _context_language(ctx)
        raise ValueError(_message("self_delegation", language))
    blocked = await delegation_blocked_message(ctx.work_id)
    if blocked is not None:
        raise ValueError(blocked)
    from app.agent import require_peer_interaction
    await require_peer_interaction(ctx.agent_id, agent_id)
    if not await _delegation_target_exists(agent_id):
        language = await _context_language(ctx)
        raise ValueError(
            _message("agent_not_found", language, agent_id=agent_id)
        )
    work_id = await run_work(
        requester_agent_id=ctx.agent_id,
        agent_id=agent_id,
        label=label,
        objective=objective,
        effort=effort,
        mode=mode,
        source_work_id=ctx.work_id,
        document_access=document_access,
    )
    # Put the child in the fast queue. Its creator enters the ``child`` wait state when the
    # current run returns, and the child starts as soon as the agent slot becomes available.
    go_next(UUID(work_id), fast=True)
    return _work_resource_uri(work_id)


async def _delegation_target_exists(agent_id: int) -> bool:
    """Check the current public Agent surface before creating a delegated Work."""

    from app.agent import get_agent_record

    return await get_agent_record(agent_id) is not None


def _agent_payload(agent: Any | None) -> dict[str, Any] | None:
    if agent is None:
        return None
    if isinstance(agent, dict):
        agent_dict = as_dict(agent)
        return {
            "id": agent_dict.get("id"),
            "first_name": agent_dict.get("first_name"),
            "last_name": agent_dict.get("last_name"),
            "code": agent_dict.get("code"),
            "job_title": agent_dict.get("job_title"),
        }
    return {
        "id": agent.id,
        "first_name": agent.first_name,
        "last_name": agent.last_name,
        "code": agent.code,
        "job_title": agent.job_title,
    }


def _isoformat_or_none(value: Any) -> str | None:
    return value.isoformat() if value is not None and hasattr(value, "isoformat") else None


def _bounded_text(value: object, *, limit: int = _FAILURE_REASON_LIMIT) -> str | None:
    """Return a non-empty bounded diagnostic string."""

    if value is None:
        return None
    normalized = str(value).strip()
    return normalized[:limit] or None


def _execution_context(work: Work, execution_result: ExecutionResult | None) -> dict[str, Any]:
    """Build a bounded runtime summary without copying prompts or model output."""

    metadata = execution_result.metadata if execution_result is not None else {}
    context: dict[str, Any] = {
        key: metadata[key]
        for key in _EXECUTION_CONTEXT_KEYS
        if key in metadata and isinstance(metadata[key], (str, int, float, bool))
    }
    dispatch = work.get_dispatch_result()
    if "driver_code" not in context and dispatch is not None and dispatch.driver_code:
        context["driver_code"] = dispatch.driver_code
    if "effort" not in context:
        context["effort"] = work.effort or "standard"
    if dispatch is not None:
        context["route"] = dispatch.decision.route
    if execution_result is not None:
        context["success"] = execution_result.success
        context["tools_used"] = list(dict.fromkeys(execution_result.tools_used))
    return context


def _failed_execution_message(
    execution_result: ExecutionResult | None,
) -> tuple[str | None, str | None]:
    """Return the last explicit failed event from a terminal execution trace."""

    if execution_result is None:
        return None, None
    for message in reversed(execution_result.messages):
        if message.success:
            continue
        reason = _bounded_text(message.content)
        if reason is None:
            continue
        source = (
            f"execution_tool:{message.tool_name}"
            if message.type == "tool" and message.tool_name
            else "execution_message"
        )
        return reason, source
    return None, None


_GENERIC_ATTEMPT_FAILURES = {
    "Attempt ended with an unsuccessful execution result.",
    "The action returned a failed result.",
    "L’action a renvoyé un résultat en échec.",
}


def _actionable_attempt_failure(value: str | None) -> str | None:
    """Keep the terminal scheduler cause unless it is only a generic wrapper."""

    return value if value is not None and value not in _GENERIC_ATTEMPT_FAILURES else None


async def _terminal_error_diagnostics(
    work: Work,
    execution_result: ExecutionResult | None,
) -> dict[str, Any]:
    """Load the last durable attempt and LLM call for an erroneous Work."""

    from app.llm import LLMCall, llm_call_service

    db = get_db()
    attempt = await db.scalar(
        select(WorkAttempt)
        .where(WorkAttempt.work_id == work.id)
        .order_by(WorkAttempt.attempt_number.desc())
        .limit(1)
    )
    llm_call = await db.scalar(
        select(LLMCall)
        .where(
            LLMCall.work_id == work.id,
            *llm_call_service.work_owned_call_predicates(),
        )
        .order_by(LLMCall.started_at.desc(), LLMCall.id.desc())
        .limit(1)
    )

    attempt_payload = (
        {
            "id": str(attempt.id),
            "attempt_number": attempt.attempt_number,
            "phase": attempt.phase,
            "status": attempt.status,
            "retryable": attempt.retryable,
            "error": _bounded_text(attempt.error),
            "started_at": _isoformat_or_none(attempt.started_at),
            "finished_at": _isoformat_or_none(attempt.finished_at),
        }
        if attempt is not None
        else None
    )
    llm_call_payload = (
        {
            "id": str(llm_call.id),
            "status": llm_call.status,
            "provider": llm_call.provider_name,
            "model": llm_call.effective_model or llm_call.requested_model,
            "finish_reason": llm_call.finish_reason,
            "error": _bounded_text(llm_call.error),
            "started_at": _isoformat_or_none(llm_call.started_at),
            "completed_at": _isoformat_or_none(llm_call.completed_at),
            "duration": llm_call.duration,
        }
        if llm_call is not None
        else None
    )

    metadata = execution_result.metadata if execution_result is not None else {}
    structured_reason = _bounded_text(metadata.get("failure_reason"))
    failure = execution_result.failure if execution_result is not None else None
    failure_reason_from_contract = _bounded_text(failure.message) if failure is not None else None
    message_reason, message_source = _failed_execution_message(execution_result)
    llm_reason = _bounded_text(llm_call.error) if llm_call is not None else None
    attempt_reason = _bounded_text(attempt.error) if attempt is not None else None
    actionable_attempt_reason = _actionable_attempt_failure(attempt_reason)
    work_reason = _bounded_text(work.last_error)
    terminal_result_reason = (
        _bounded_text(execution_result.result)
        if execution_result is not None and not execution_result.success
        else None
    )
    reason_candidates = (
        (structured_reason, "execution_metadata"),
        (failure_reason_from_contract, "execution_failure"),
        (actionable_attempt_reason, "attempt"),
        (message_reason, message_source),
        (llm_reason, "llm_call"),
        (attempt_reason, "attempt"),
        (work_reason, "work"),
        (terminal_result_reason, "execution_result"),
    )
    failure_reason: str | None = None
    failure_source: str | None = None
    for candidate, source in reason_candidates:
        if candidate is not None:
            failure_reason = candidate
            failure_source = source
            break

    return {
        "failure_code": _bounded_text(metadata.get("failure_code")) or (
            failure.code if failure is not None else None
        ),
        "failure_reason": failure_reason,
        "failure_source": failure_source,
        "last_error": work_reason,
        "attempt_count": work.attempt_count,
        "latest_attempt": attempt_payload,
        "latest_llm_call": llm_call_payload,
        "execution_context": _execution_context(work, execution_result),
    }


async def get_work(
    work_id: str | UUID,
    *,
    language: str | None = None,
) -> dict[str, Any]:
    """Return the main attributes of a work item."""
    started_at = time.perf_counter()
    lang = language if is_supported(language) else default_language()
    work = await _get_work_light(work_id, language=lang)
    if work is None:
        raise ValueError(_message("work_not_found", lang, work_id=work_id))

    agent_id = work.get("agent_id")
    requester_agent_id = work.get("requester_agent_id")
    agent_ids = [
        value for value in (agent_id, requester_agent_id)
        if value is not None
    ]
    agents = await _get_agents_light(agent_ids)

    agent_payload = _agent_payload(agents.get(agent_id) if agent_id is not None else None)
    requester_payload = _agent_payload(
        agents.get(requester_agent_id) if requester_agent_id is not None else None
    )
    status = work.get("status")
    objectives = work.get("objectives")
    feedback = work.get("feedback")
    objectives_chars = work.get("objectives_chars") or 0
    feedback_chars = work.get("feedback_chars") or 0
    work_uuid = work["id"]

    # Detailed progress is available only for a planned work.
    from app.agent import get_plan_progress

    progress = await get_plan_progress(
        work_uuid if isinstance(work_uuid, UUID) else UUID(str(work_uuid))
    )
    resolved_work = await _resolve_work(work_uuid, language=lang)
    if resolved_work is None:
        raise ValueError(_message("work_not_found", lang, work_id=work_id))
    from app.work.operational_state import inspect_operational_state

    operational = await inspect_operational_state(resolved_work)
    outcome = _work_outcome(resolved_work)
    from .activity_snapshot import activity_snapshots

    activity = (await activity_snapshots([resolved_work]))[0]
    execution_result = resolved_work.get_execution_result()
    diagnostics = (
        await _terminal_error_diagnostics(resolved_work, execution_result)
        if resolved_work.status == WorkStatus.ERROR
        else {
            "failure_code": None,
            "failure_reason": None,
            "failure_source": None,
            "last_error": _bounded_text(resolved_work.last_error),
            "attempt_count": resolved_work.attempt_count,
            "latest_attempt": None,
            "latest_llm_call": None,
            "execution_context": _execution_context(resolved_work, execution_result),
        }
    )

    logger.info(
        "MCP get_work: read id={} status={} feedback_chars={} progress={} duration={:.3f}s",
        work_uuid,
        status.value if isinstance(status, WorkStatus) else status,
        feedback_chars,
        f"{progress['percent']}%" if progress else "-",
        time.perf_counter() - started_at,
    )
    return {
        "id": str(work_uuid),
        "resource_uri": _work_resource_uri(work_uuid),
        "progress": progress,
        "label": work.get("label"),
        "agent_id": agent_id,
        "agent": agent_payload,
        "requester_agent_id": requester_agent_id,
        "requester_agent": requester_payload,
        "sender_agent": requester_payload,
        "ai": work.get("ai"),
        "status": status.value if isinstance(status, WorkStatus) else str(status),
        "outcome": outcome,
        "objective_blocker": objective_blocker(resolved_work.data) if outcome == "BLOCKED" else None,
        "paused": bool(work.get("paused")),
        "objectives": objectives,
        "objectives_chars": objectives_chars,
        "objectives_truncated": objectives_chars > _OBJECTIVES_LIMIT,
        "feedback": feedback,
        "feedback_chars": feedback_chars,
        "feedback_truncated": feedback_chars > _FEEDBACK_LIMIT,
        **diagnostics,
        "latest_attempt": diagnostics["latest_attempt"] or activity.latest_attempt,
        **operational,
        "activity": activity.model_dump(mode="json"),
        "revision": resolved_work.revision,
        "work_plan_revision": (resolved_work.data or {}).get("work_plan_revision", 0),
        "work_plan": (resolved_work.data or {}).get("work_plan"),
    }


def _inspection_window(
    date_debut: datetime,
    date_fin: datetime,
    limit: int,
) -> tuple[datetime, datetime, int]:
    """Validate an inclusive MCP inspection range and its result limit."""
    if date_debut.tzinfo is None or date_debut.utcoffset() is None:
        raise ValueError("date_debut must include a timezone offset")
    if date_fin.tzinfo is None or date_fin.utcoffset() is None:
        raise ValueError("date_fin must include a timezone offset")
    if date_debut > date_fin:
        raise ValueError("date_debut must be earlier than or equal to date_fin")
    if limit < 1 or limit > _INSPECTION_LIMIT_MAX:
        raise ValueError(f"limit must be between 1 and {_INSPECTION_LIMIT_MAX}")
    return date_debut, date_fin, limit


def _user_payload(user: dict[str, Any] | None) -> dict[str, Any] | None:
    """Return the non-sensitive identity fields of a dashboard user."""
    if user is None:
        return None
    return {
        "id": user.get("id"),
        "email": user.get("email"),
        "display_name": user.get("display_name"),
    }


async def _get_users_light(user_ids: list[int | None]) -> dict[int, dict[str, Any]]:
    """Load non-sensitive user identity fields in one query."""
    from core.user.models import User

    ids = {value for value in user_ids if value is not None}
    if not ids:
        return {}
    result = await get_db().execute(
        select(
            User.id.label("id"),
            User.email.label("email"),
            User.display_name.label("display_name"),
        ).where(User.id.in_(ids))
    )
    return {int(row["id"]): dict(row) for row in result.mappings().all()}


async def inspect_work(
    work_id: str | UUID,
    *,
    language: str | None = None,
) -> dict[str, Any]:
    """Build the complete, JSON-compatible inspection payload for one work item."""
    from app.llm import LLMCall, llm_call_service

    lang = language if is_supported(language) else default_language()
    work = await _resolve_work(work_id, language=lang)
    if work is None:
        raise ValueError(_message("work_not_found", lang, work_id=work_id))

    db = get_db()
    children_result = await db.execute(
        Work.histo_filter(
            select(Work)
            .where(Work.parent_id == work.id)
            .order_by(Work.created_at.asc(), Work.id.asc())
        )
    )
    from app.work.operational_state import inspect_operational_state, operational_snapshot

    child_work_items = list(children_result.scalars().all())
    children: list[dict[str, Any]] = []
    for child in child_work_items:
        children.append({
            "id": str(child.id),
            "resource_uri": _work_resource_uri(child.id),
            "label": child.label,
            "objective": child.objective,
            "status": child.status.value,
            "outcome": _work_outcome(child),
            "paused": child.paused,
            "agent_id": child.agent_id,
            "created_at": _isoformat_or_none(child.created_at),
            **(await inspect_operational_state(child)),
        })

    llm_result = await db.execute(
        select(LLMCall.id)
        .where(
            LLMCall.work_id == work.id,
            *llm_call_service.work_owned_call_predicates(),
        )
        .order_by(LLMCall.started_at.asc(), LLMCall.id.asc())
    )
    llm_call_ids = [str(value) for value in llm_result.scalars().all()]

    attempts_result = await db.execute(
        select(WorkAttempt)
        .where(WorkAttempt.work_id == work.id)
        .order_by(WorkAttempt.attempt_number.asc())
    )
    attempts = [
        {
            "id": str(attempt.id),
            "attempt_number": attempt.attempt_number,
            "phase": attempt.phase,
            "status": attempt.status,
            "worker_id": attempt.worker_id,
            "lease_token": str(attempt.lease_token),
            "started_at": _isoformat_or_none(attempt.started_at),
            "finished_at": _isoformat_or_none(attempt.finished_at),
            "retryable": attempt.retryable,
            "error": attempt.error,
            "cost": attempt.cost,
            "data": attempt.data,
        }
        for attempt in attempts_result.scalars().all()
    ]
    amendment_rows = (
        await db.scalars(
            select(WorkAmendment)
            .where(WorkAmendment.work_id == work.id)
            .order_by(WorkAmendment.created_at.asc(), WorkAmendment.id.asc())
        )
    ).all()
    amendments = [
        {
            "id": str(amendment.id),
            "source_kind": amendment.source_kind,
            "source_id": amendment.source_id,
            "disposition": amendment.disposition,
            "instruction": amendment.instruction,
            "reason": amendment.reason,
            "created_at": _isoformat_or_none(amendment.created_at),
            "applied_at": _isoformat_or_none(amendment.applied_at),
        }
        for amendment in amendment_rows
    ]

    agents = await _get_agents_light([work.agent_id, work.requester_agent_id])
    users = await _get_users_light([work.created_by, work.updated_by, work.deleted_by])
    agent = _agent_payload(agents.get(work.agent_id)) if work.agent_id is not None else None
    requester = (
        _agent_payload(agents.get(work.requester_agent_id))
        if work.requester_agent_id is not None
        else None
    )

    from app.agent import get_plan_progress

    payload = WorkSchema.model_validate(work).model_dump(mode="json")
    payload.update({
        "resource_uri": _work_resource_uri(work.id),
        "outcome": _work_outcome(work),
        "agent": agent,
        "owner": agent,
        "requester_agent": requester,
        "creator_user": _user_payload(users.get(work.created_by)) if work.created_by else None,
        "updater_user": _user_payload(users.get(work.updated_by)) if work.updated_by else None,
        "progress": await get_plan_progress(work.id),
        "lease_token": str(work.lease_token) if work.lease_token is not None else None,
        "lease_owner": work.lease_owner,
        "lease_expires_at": _isoformat_or_none(work.lease_expires_at),
        "next_attempt_at": _isoformat_or_none(work.next_attempt_at),
        "attempt_count": work.attempt_count,
        "consecutive_failures": work.consecutive_failures,
        "last_error": work.last_error,
        "cancel_requested": work.cancel_requested,
        "attempts": attempts,
        "amendments": amendments,
        "child_work_items": children,
        "llm_calls": llm_call_ids,
        **operational_snapshot(work, child_work_items),
    })
    return payload


def _work_outcome(work: Work) -> str:
    return work_outcome(work.status, work.data)


async def inspect_work_items(
    date_debut: datetime,
    date_fin: datetime,
    *,
    limit: int = 20,
    actor_agent_id: int | None = None,
) -> list[dict[str, Any]]:
    """List recent work previews in an inclusive datetime range."""
    start, end, safe_limit = _inspection_window(date_debut, date_fin, limit)
    result = await get_db().execute(
        select(
            Work.id.label("id"),
            Work.label.label("label"),
            Work.objective.label("objective"),
            Work.agent_id.label("agent_id"),
            Work.created_at.label("created_at"),
            Agent.first_name.label("owner_first_name"),
            Agent.last_name.label("owner_last_name"),
            Agent.code.label("owner_code"),
            Agent.job_title.label("owner_job_title"),
        )
        .select_from(Work)
        .outerjoin(Agent, Agent.id == Work.agent_id)
        .where(
            Work.deleted_at.is_(None),
            await agent_work_filter(actor_agent_id) if actor_agent_id is not None else true(),
            Work.created_at >= start,
            Work.created_at <= end,
        )
        .order_by(Work.created_at.desc(), Work.id.desc())
        .limit(safe_limit)
    )
    items: list[dict[str, Any]] = []
    for row in result.mappings().all():
        agent_id = row["agent_id"]
        owner = None
        if agent_id is not None:
            owner = {
                "id": agent_id,
                "first_name": row["owner_first_name"],
                "last_name": row["owner_last_name"],
                "code": row["owner_code"],
                "job_title": row["owner_job_title"],
            }
        items.append({
            "id": str(row["id"]),
            "resource_uri": _work_resource_uri(row["id"]),
            "label": row["label"],
            "objective": visible_text(str(row["objective"] or ""))[:_OBJECTIVES_LIMIT],
            "owner": owner,
            "created_at": _isoformat_or_none(row["created_at"]),
        })
    return items


async def list_running_work_items(
    ctx: McpToolContext,
    *,
    limit: int = 20,
) -> list[dict[str, Any]]:
    """Return active root work_items except the current work item and current root."""
    db = get_db()
    current_root_id = await _current_root_id(ctx)
    safe_limit = max(1, min(int(limit or 20), 100))

    query = (
        select(
            Work.id.label("id"),
            Work.label.label("label"),
            Work.agent_id.label("agent_id"),
            Work.requester_agent_id.label("requester_agent_id"),
            Work.status.label("status"),
            Work.paused.label("paused"),
            Work.created_at.label("created_at"),
            Work.updated_at.label("updated_at"),
            func.substr(Work.objective, 1, 500).label("objectives"),
            func.length(Work.objective).label("objectives_chars"),
        )
        .where(Work.parent_id.is_(None))
        .where(Work.status.in_(_ACTIVE_STATUSES))
        .where(await agent_work_filter(ctx.agent_id, manage=True))
        .order_by(Work.updated_at.desc(), Work.created_at.desc())
        .limit(safe_limit)
    )
    if current_root_id is not None:
        query = query.where(Work.id != current_root_id)
    result = await db.execute(Work.histo_filter(query))
    rows = [dict(row) for row in result.mappings().all()]

    items: list[dict[str, Any]] = []
    for row in rows:
        status = row.get("status")
        work_id = row["id"]
        from app.agent import get_plan_progress

        progress = await get_plan_progress(
            work_id if isinstance(work_id, UUID) else UUID(str(work_id))
        )
        resolved_work = await _resolve_work(work_id)
        if resolved_work is None:
            continue
        from app.work.operational_state import inspect_operational_state

        operational = await inspect_operational_state(resolved_work)
        items.append({
            "id": str(work_id),
            "resource_uri": _work_resource_uri(work_id),
            "progress": progress,
            "label": row.get("label"),
            "agent_id": row.get("agent_id"),
            "requester_agent_id": row.get("requester_agent_id"),
            "status": status.value if isinstance(status, WorkStatus) else str(status),
            "paused": bool(row.get("paused")),
            "objectives": row.get("objectives"),
            "objectives_truncated": (row.get("objectives_chars") or 0) > 500,
            "created_at": _isoformat_or_none(row.get("created_at")),
            "updated_at": _isoformat_or_none(row.get("updated_at")),
            **operational,
        })
    return items


async def list_paused_work_items(
    ctx: McpToolContext,
    *,
    limit: int = 20,
) -> list[dict[str, Any]]:
    """Return root work_items explicitly paused by a human."""
    db = get_db()
    current_root_id = await _current_root_id(ctx)
    safe_limit = max(1, min(int(limit or 20), 100))

    query = (
        select(
            Work.id.label("id"),
            Work.label.label("label"),
            Work.agent_id.label("agent_id"),
            Work.requester_agent_id.label("requester_agent_id"),
            Work.status.label("status"),
            Work.data.label("data"),
            Work.created_at.label("created_at"),
            Work.updated_at.label("updated_at"),
            func.substr(Work.objective, 1, 500).label("objectives"),
            func.length(Work.objective).label("objectives_chars"),
        )
        .where(Work.parent_id.is_(None))
        .where(Work.paused.is_(True))
        .where(await agent_work_filter(ctx.agent_id, manage=True))
        .where(Work.status.not_in(_TERMINAL_STATUSES))
        .order_by(Work.updated_at.desc(), Work.created_at.desc())
        .limit(safe_limit)
    )
    if current_root_id is not None:
        query = query.where(Work.id != current_root_id)
    result = await db.execute(Work.histo_filter(query))
    rows = [dict(row) for row in result.mappings().all()]

    from app.work import work_service

    items: list[dict[str, Any]] = []
    for row in rows:
        # Only human-held work_items belong here. Internal dependency waits cannot be resumed by an
        # agent and are therefore excluded.
        data = as_dict(row.get("data"))
        reasons: Any = data.get("pause_reasons")
        if not isinstance(reasons, list) or work_service.PAUSE_USER not in reasons:
            continue
        status = row.get("status")
        work_id = row["id"]
        from app.agent import get_plan_progress

        progress = await get_plan_progress(
            work_id if isinstance(work_id, UUID) else UUID(str(work_id))
        )
        items.append({
            "id": str(work_id),
            "resource_uri": _work_resource_uri(work_id),
            "progress": progress,
            "label": row.get("label"),
            "agent_id": row.get("agent_id"),
            "requester_agent_id": row.get("requester_agent_id"),
            "status": status.value if isinstance(status, WorkStatus) else str(status),
            "paused": True,
            "objectives": row.get("objectives"),
            "objectives_truncated": (row.get("objectives_chars") or 0) > 500,
            "created_at": _isoformat_or_none(row.get("created_at")),
            "updated_at": _isoformat_or_none(row.get("updated_at")),
        })
    return items


async def stop_work(
    ctx: McpToolContext,
    *,
    work_id: str,
    reason: str | None = None,
) -> dict[str, Any]:
    """Stop an active root or delegated subtree without touching its ancestors."""
    from . import scheduler, work_service

    target = await _manageable_execution_target(ctx, work_id)

    if target.status in _TERMINAL_STATUSES:
        return {
            "stopped": False,
            "id": str(target.id),
            "resource_uri": _work_resource_uri(target.id),
            "status": target.status.value,
            "message": _message("already_terminal", _work_language(target)),
        }

    stopper = f"agent {ctx.agent_id}"
    clean_reason = " ".join(str(reason or "").strip().split())
    if len(clean_reason) > _STOP_FEEDBACK_LIMIT:
        clean_reason = clean_reason[: _STOP_FEEDBACK_LIMIT - 3].rstrip() + "..."
    target_language = _work_language(target)
    feedback = _message("stopped_by", target_language, stopper=stopper)
    if clean_reason:
        feedback = _message(
            "stopped_by_with_reason",
            target_language,
            stopper=stopper,
            reason=clean_reason,
        )

    stopped_ids = await work_service.stop_agent_tree(target, feedback)

    cancelled = [str(tid) for tid in stopped_ids if scheduler.cancel(tid)]
    scheduler.wake()

    return {
        "stopped": True,
        "id": str(target.id),
        "resource_uri": _work_resource_uri(target.id),
        "stopped_work_ids": [str(tid) for tid in stopped_ids],
        "stopped_work_uris": [_work_resource_uri(tid) for tid in stopped_ids],
        "cancelled_running_work_ids": cancelled,
        "message": _message(
            "stopped_count",
            await _context_language(ctx, fallback=target),
            count=len(stopped_ids),
        ),
    }


async def _manageable_execution_target(ctx: McpToolContext, work_id: str) -> Work:
    language = await _context_language(ctx)
    target = await _resolve_work(work_id, language=language, actor_agent_id=ctx.agent_id, manage=True, lock=True)
    if target is None:
        raise PermissionError(_message("work_not_found", language, work_id=work_id))
    await require_agent_work_access(target, ctx.agent_id, manage=True)
    if target.parent_id is not None and not is_peer_delegated_child(target):
        raise ValueError(_message("root_only", await _context_language(ctx, fallback=target)))
    current = await _resolve_work(ctx.work_id) if ctx.work_id is not None else await _infer_current_work(ctx)
    seen: set[UUID] = set()
    while current is not None and current.id not in seen:
        if current.id == target.id:
            raise ValueError(_message("self_stop", await _context_language(ctx, fallback=target)))
        seen.add(current.id)
        current = await _resolve_work(current.parent_id) if current.parent_id is not None else None
    return target


async def control_agent_work(ctx: McpToolContext, work_id: str, *, command: Literal["pause", "resume"]) -> dict[str, Any]:
    from . import work_service
    from .runner import go_next

    target = await _manageable_execution_target(ctx, work_id)
    if command == "pause":
        changed = await work_service.pause_tree(target.id, actor_agent_id=ctx.agent_id)
        action = "paused" if changed is not None and changed.status not in _TERMINAL_STATUSES else "unchanged"
    else:
        changed, action = await work_service.resume_or_retry(target, actor_agent_id=ctx.agent_id)
        if changed is not None and action != "unchanged" and not changed.paused:
            go_next(changed.id, fast=True)
    if changed is None:
        raise ValueError("Work not found.")
    return {**await get_work(changed.id, language=_work_language(changed)), "action": action}


async def amend_agent_work(ctx: McpToolContext, work_id: str, *, expected_revision: int,
                          objective: str, disposition: str, reason: str | None) -> dict[str, Any]:
    from .amendment_service import amend_work
    from .work_service import WorkEditConflict, WorkRevisionConflict

    target = await _manageable_execution_target(ctx, work_id)
    check_new_instruction = None
    if target.agent_id is not None and target.agent_id != ctx.agent_id:
        await _require_delegated_document_access(ctx.agent_id, target.agent_id, objective, "read")
        decoded = unescape(objective)
        if decoded != objective:
            check_new_instruction = partial(
                _require_delegated_document_access, ctx.agent_id, target.agent_id, decoded, "read",
            )
    source = _work_resource_uri(ctx.work_id) if ctx.work_id is not None else f"agent:{ctx.agent_id}"
    # Keep the submitted objective in the replay key.
    key = hashlib.sha256(json.dumps(
        [ctx.agent_id, source, str(target.id), expected_revision, objective, disposition, reason],
    ).encode()).hexdigest()
    try:
        result = await amend_work(work_id=target.id, expected_revision=expected_revision,
            instruction=objective, disposition=disposition, reason=reason,
            source_kind="agent_work", source_id=source, idempotency_key=key,
            check_new_instruction=check_new_instruction)
    except (WorkRevisionConflict, WorkEditConflict) as exc:
        return {"created": False, "amended": False, "action": "CONFLICT", "conflict": str(exc),
                **await get_work(target.id, language=_work_language(target))}
    return {"created": False, "amended": result.created, "action": result.amendment.disposition,
            "amendment_id": str(result.amendment.id), "deferred": result.deferred,
            **await get_work(result.work.id, language=_work_language(result.work))}


def _work_light_select() -> Any:
    return (
        select(
            Work.id.label("id"),
            Work.label.label("label"),
            Work.agent_id.label("agent_id"),
            Work.requester_agent_id.label("requester_agent_id"),
            Work.ai.label("ai"),
            Work.status.label("status"),
            Work.paused.label("paused"),
            func.substr(Work.objective, 1, _OBJECTIVES_LIMIT).label("objectives"),
            func.length(Work.objective).label("objectives_chars"),
            func.substr(Work.feedback, 1, _FEEDBACK_LIMIT).label("feedback"),
            func.length(Work.feedback).label("feedback_chars"),
        )
        .select_from(Work)
        .where(Work.deleted_at.is_(None))
    )


async def _get_work_light(
    work_id: str | UUID,
    *,
    language: str | None = None,
) -> dict[str, Any] | None:
    db = get_db()
    selector = _work_selector(work_id)
    raw_id = str(selector).strip()
    try:
        work_uuid = selector if isinstance(selector, UUID) else UUID(raw_id)
    except ValueError:
        lang = language if is_supported(language) else default_language()
        if len(raw_id) < 8:
            raise ValueError(_message("invalid_uuid", lang, work_id=work_id)) from None
        query = (
            _work_light_select()
            .where(cast(Work.id, String).ilike(f"{raw_id}%"))
            .limit(2)
        )
        result = await db.execute(query)
        matches = [dict(row) for row in result.mappings().all()]
        if len(matches) > 1:
            raise ValueError(_message(
                "ambiguous_uuid_prefix", lang, work_id=work_id
            )) from None
        work = matches[0] if matches else None
        if work is not None:
            logger.info("MCP get_work: prefix {} resolved to {}", work_id, work["id"])
        return work

    result = await db.execute(_work_light_select().where(Work.id == work_uuid))
    row = result.mappings().one_or_none()
    return dict(row) if row is not None else None


async def _resolve_work(
    work_id: str | UUID,
    *,
    language: str | None = None,
    actor_agent_id: int | None = None,
    manage: bool = False,
    lock: bool = False,
) -> Work | None:
    """Resolve a work item by canonical URI, full UUID, or unique UUID prefix."""
    db = get_db()
    statement = select(Work)
    if actor_agent_id is not None:
        statement = statement.where(await agent_work_filter(actor_agent_id, manage=manage))
    if lock:
        statement = statement.with_for_update(key_share=True).execution_options(populate_existing=True)
    selector = _work_selector(work_id)
    raw_id = str(selector).strip()
    try:
        work_uuid = selector if isinstance(selector, UUID) else UUID(raw_id)
    except ValueError:
        lang = language if is_supported(language) else default_language()
        if len(raw_id) < 8:
            raise ValueError(_message("invalid_uuid", lang, work_id=work_id)) from None
        query = (
            statement
            .where(cast(Work.id, String).ilike(f"{raw_id}%"))
            .limit(2)
        )
        result = await db.execute(Work.histo_filter(query))
        matches = list(result.scalars().all())
        if len(matches) > 1:
            raise ValueError(_message(
                "ambiguous_uuid_prefix", lang, work_id=work_id
            )) from None
        return matches[0] if matches else None

    result = await db.execute(Work.histo_filter(statement.where(Work.id == work_uuid)))
    return result.scalar_one_or_none()


async def _root_id_for_work(work: Work) -> UUID:
    """Walk from a work item to its root."""
    root = work
    seen: set[UUID] = {root.id}
    while root.parent_id is not None and root.parent_id not in seen:
        parent = await _resolve_work(root.parent_id)
        if parent is None:
            break
        seen.add(parent.id)
        root = parent
    return root.id


async def _infer_current_work(ctx: McpToolContext) -> Work | None:
    """Hermes HTTP fallback: return this agent's most recent active work."""
    db = get_db()
    query = (
        select(Work)
        .where(Work.agent_id == ctx.agent_id)
        .where(Work.status.in_((WorkStatus.DISPATCH, WorkStatus.EXEC, WorkStatus.PLAN)))
        .order_by(Work.updated_at.desc(), Work.created_at.desc())
        .limit(1)
    )
    result = await db.execute(Work.histo_filter(query))
    return result.scalar_one_or_none()


async def _current_root_id(ctx: McpToolContext) -> UUID | None:
    current: Work | None = None
    if ctx.work_id is not None:
        current = await _resolve_work(ctx.work_id)
    if current is None:
        current = await _infer_current_work(ctx)
    if current is None:
        return None
    return await _root_id_for_work(current)


async def _context_language(
    ctx: McpToolContext,
    *,
    fallback: Work | None = None,
) -> str:
    """Return the durable language associated with an MCP call."""

    try:
        current: Work | None = None
        if ctx.work_id is not None:
            current = await _resolve_work(ctx.work_id)
        if current is None:
            current = await _infer_current_work(ctx)
        return _work_language(current or fallback)
    except RuntimeError:
        # Some direct callers and unit tests intentionally run without a bound DB context.
        return _work_language(fallback)


async def _get_agents_light(agent_ids: Any) -> dict[int, dict[str, Any]]:
    ids = {int(agent_id) for agent_id in agent_ids if agent_id is not None}
    if not ids:
        return {}
    db = get_db()
    result = await db.execute(
        select(
            Agent.id.label("id"),
            Agent.first_name.label("first_name"),
            Agent.last_name.label("last_name"),
            Agent.code.label("code"),
            Agent.job_title.label("job_title"),
        ).where(Agent.id.in_(ids))
    )
    return {int(row["id"]): dict(row) for row in result.mappings().all()}


def _parse_forced_effort(effort: Optional[str]) -> Optional[ExecutionEffort]:
    """Parse an explicit effort; automatic or unknown values return ``None``."""
    value = str(effort or "").strip().lower()
    if value == "standard":
        return "standard"
    if value == "high":
        return "high"
    return None


def _parse_forced_route(mode: Optional[str]) -> Optional[ForcedRoute]:
    """Parse an explicit route; automatic or unknown values return ``None``."""
    value = str(mode or "").strip().lower()
    if value == "exec":
        return "EXEC"
    if value == "plan":
        return "PLAN"
    return None


async def run_work(
    requester_agent_id: int,
    agent_id: int,
    label: str,
    objective: str,
    effort: Optional[str] = None,
    mode: Optional[str] = None,
    source_work_id: Optional[UUID] = None,
    document_access: Literal["read", "write"] = "read",
) -> str:
    """Create an AI work, store its requester, and return its UUID without inline execution."""
    work_id = await create_work(
        requester_agent_id=requester_agent_id,
        agent_id=agent_id,
        label=label,
        objective=objective,
        effort=effort,
        mode=mode,
        source_work_id=source_work_id,
        document_access=document_access,
    )
    return str(work_id)


async def delegation_blocked_message(source_work_id: Optional[UUID]) -> Optional[str]:
    """Return a delegation rejection message, or ``None`` when delegation is allowed.

    A human-held work cannot create children, and the collaboration round limit prevents an
    unbounded delegation loop.
    """
    if source_work_id is None:
        return None
    from app.work import collab, work_service
    from core.params import runtime_settings

    parent = await work_service.get_by_id(source_work_id)
    if parent is None:
        return None
    if work_service.is_held_by_user(parent):
        return _message("paused_delegation", _work_language(parent))
    if collab.collab_rounds(parent) >= runtime_settings.WORK_ASK_AGENT_MAX_ROUNDS:
        return _message("round_limit", _work_language(parent))
    return None


async def create_work(
    requester_agent_id: int,
    agent_id: int,
    label: str,
    objective: str,
    effort: Optional[str] = None,
    mode: Optional[str] = None,
    source_work_id: Optional[UUID] = None,
    document_access: Literal["read", "write"] = "read",
    *,
    through_messenger: bool = False,
) -> UUID:
    """Add an AI work to the current session and return its UUID.

    ``auto_approve`` is never set here because an agent-created work cannot approve itself or
    bypass approval through a peer. Only a human may grant it through the API or UI, after which
    ancestor resolution applies it to eligible descendants. ``source_work_id`` records the
    causal continuation and lets source lineage establish the parent.
    """
    from app.work import work_service

    if not through_messenger:
        await require_work_delegation(requester_agent_id, agent_id)
    await _require_delegated_document_access(
        requester_agent_id, agent_id, objective, document_access,
    )
    if source_work_id is not None:
        source = await work_service.get_by_id(source_work_id, for_update=True)
        if source is None or source.agent_id != requester_agent_id:
            raise PermissionError("The source work does not belong to the requesting agent.")
        if source.status in _TERMINAL_STATUSES or work_service.is_held_by_user(source):
            raise PermissionError("A terminal or manually held work cannot admit a peer request.")

    work_id = uuid4()
    forced_effort = _parse_forced_effort(effort)
    work_data = WorkCreate(
        agent_id=agent_id,
        requester_agent_id=requester_agent_id,
        label=label,
        objective=objective,
        status=WorkStatus.CREATE,
        ai=True,
        cost=0.0,
        effort=forced_effort or "standard",
        forced_effort=forced_effort,
        forced_route=_parse_forced_route(mode),
    )
    await work_service.apply_source_lineage(work_data, source_work_id)
    db = get_db()
    work = work_service.build(work_data)
    work.id = work_id
    await work_service.apply_requester_lineage(work)
    from .execution_scope import initialize_scope
    await initialize_scope(work, db=db)
    await work_service.apply_topic_lineage(work, db=db)
    db.add(work)
    logger.info("MCP work create: work added to session id={}", work_id)
    return work_id


async def _require_delegated_document_access(
    requester_agent_id: int, agent_id: int, objective: str, access: Literal["read", "write"],
) -> None:
    """Fail before launching work on a native reference inaccessible to its recipient."""
    from app.agent import require_delegated_resource_access
    references = sorted(set(re.findall(
        r"document://[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}", objective,
    )))
    if not references:
        return
    language = await context_language(McpToolContext(agent_id=requester_agent_id, runtime="internal"))
    for uri in references:
        try:
            await require_delegated_resource_access(requester_agent_id, agent_id, uri, access)
        except PermissionError as exc:
            raise ValueError(_message(
                "document_access_required", language, agent_id=agent_id, uri=uri, access=access,
            )) from exc
