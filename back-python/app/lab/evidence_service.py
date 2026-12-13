"""Live evidence collection for one canonical Galaris work."""

from __future__ import annotations

import re
from dataclasses import dataclass
from datetime import datetime
from typing import Any, cast
from uuid import UUID

from pydantic import BaseModel
from sqlalchemy import or_, select
from sqlalchemy.orm import selectinload

from app.agent import (
    list_driver_statuses,
    resolve_pipeline_policy,
    resolve_tool_profile,
)
from app.agent import agent_service
from app.llm import llm_call_service, llm_service
from app.process import process_service
from app.skill import skill_service
from app.work import Work, WorkStatus
from app.work.models import WorkAttempt
from app.services import list_agent_mcp_tools
from core.database import get_db
from core.params import runtime_settings

from . import evaluation_service
from .schemas import EvidenceCoverage, LabWorkSummary

_MAX_RELATED_WORK_ITEMS = 50
_MAX_LLM_CALLS = 200
_MAX_PROCESS_RUNS = 100
_SECRET_KEYS = frozenset(
    {
        "api_key",
        "apikey",
        "authorization",
        "password",
        "passwd",
        "secret",
        "token",
        "credential",
        "credentials",
        "access_token",
        "refresh_token",
        "auth_token",
        "bearer_token",
        "callback_token",
        "webhook_token",
        "client_secret",
        "private_key",
    }
)
_SECRET_KEY_FRAGMENTS = (
    "api_key",
    "apikey",
    "authorization",
    "password",
    "passwd",
    "credential",
    "client_secret",
    "private_key",
)
_SECRET_KEY_SUFFIXES = (
    "_secret",
    "_token",
)
_BEARER_PATTERN = re.compile(r"(?i)(bearer\s+)[a-z0-9._~+/=-]{12,}")
_RUNTIME_FIELDS = (
    "WORK_ACTION_MAX_ATTEMPTS",
    "WORK_NETWORK_MAX_ATTEMPTS",
    "WORK_ACTION_TIMEOUT_SECONDS",
    "WORK_TOOL_TIMEOUT_SECONDS",
    "WORK_PLAN_MAX_DEPTH",
    "WORK_PLAN_MAX_LEAVES",
    "WORK_AGENT_MAX_REQUESTS",
    "WORK_AGENT_MAX_TOOL_CALLS",
    "WORK_ASK_AGENT_TIMEOUT_SECONDS",
    "WORK_ASK_AGENT_MAX_ROUNDS",
)


@dataclass(frozen=True)
class WorkEvidenceBundle:
    summary: LabWorkSummary
    payload: dict[str, Any]
    coverage: EvidenceCoverage


def _jsonable(value: Any) -> Any:
    if isinstance(value, BaseModel):
        return _jsonable(value.model_dump(mode="json"))
    if isinstance(value, dict):
        mapping = cast(dict[Any, Any], value)
        return {str(key): _jsonable(item) for key, item in mapping.items()}
    if isinstance(value, list):
        return [_jsonable(item) for item in cast(list[Any], value)]
    if isinstance(value, tuple):
        return [_jsonable(item) for item in cast(tuple[Any, ...], value)]
    if isinstance(value, set):
        return [_jsonable(item) for item in cast(set[Any], value)]
    if isinstance(value, frozenset):
        return [_jsonable(item) for item in cast(frozenset[Any], value)]
    if isinstance(value, (datetime, UUID)):
        return str(value)
    if isinstance(value, (str, int, float, bool)) or value is None:
        return value
    return str(value)


def _is_secret_key(key: str) -> bool:
    normalized = re.sub(r"[^a-z0-9]+", "_", key.lower()).strip("_")
    if normalized in _SECRET_KEYS:
        return True
    if any(fragment in normalized for fragment in _SECRET_KEY_FRAGMENTS):
        return True
    return normalized.endswith(_SECRET_KEY_SUFFIXES)


def sanitize_evidence(value: Any, *, key: str = "") -> Any:
    """Remove credential-shaped values before evidence reaches an analysis model."""

    if _is_secret_key(key):
        return "[REDACTED]"
    normalized = _jsonable(value)
    if isinstance(normalized, dict):
        mapping = cast(dict[Any, Any], normalized)
        return {
            str(child_key): sanitize_evidence(child, key=str(child_key))
            for child_key, child in mapping.items()
        }
    if isinstance(normalized, list):
        return [
            sanitize_evidence(item, key=key)
            for item in cast(list[Any], normalized)
        ]
    if isinstance(normalized, str):
        return _BEARER_PATTERN.sub(r"\1[REDACTED]", normalized)
    return normalized


async def _work_rows(work_ids: set[UUID]) -> list[Work]:
    if not work_ids:
        return []
    query = (
        select(Work)
        .options(selectinload(Work.agent))
        .where(Work.id.in_(work_ids))
    )
    return list((await get_db().scalars(Work.histo_filter(query))).all())


async def _work_graph(work_id: UUID) -> tuple[Work, list[Work], bool]:
    root = await evaluation_service.get_work(work_id)
    if root is None:
        raise LookupError("work_not_found")

    known: dict[UUID, Work] = {root.id: root}
    truncated = False

    ancestor_ids = {
        value for value in (root.parent_id, root.source_work_id) if value is not None
    }
    while ancestor_ids and len(known) < _MAX_RELATED_WORK_ITEMS:
        rows = await _work_rows(ancestor_ids - known.keys())
        if not rows:
            break
        for row in rows:
            known[row.id] = row
        ancestor_ids = {
            value
            for row in rows
            for value in (row.parent_id, row.source_work_id)
            if value is not None and value not in known
        }

    frontier = {root.id}
    while frontier and len(known) < _MAX_RELATED_WORK_ITEMS:
        query = (
            select(Work)
            .options(selectinload(Work.agent))
            .where(
                or_(
                    Work.parent_id.in_(frontier),
                    Work.source_work_id.in_(frontier),
                )
            )
        )
        rows = list((await get_db().scalars(Work.histo_filter(query))).all())
        new_rows = [row for row in rows if row.id not in known]
        remaining = _MAX_RELATED_WORK_ITEMS - len(known)
        if len(new_rows) > remaining:
            new_rows = new_rows[:remaining]
            truncated = True
        for row in new_rows:
            known[row.id] = row
        frontier = {row.id for row in new_rows}

    if len(known) >= _MAX_RELATED_WORK_ITEMS and frontier:
        truncated = True
    related = [work for current_id, work in known.items() if current_id != root.id]
    related.sort(key=lambda work: (work.created_at or datetime.min, str(work.id)))
    return root, related, truncated


def _work_payload(work: Work, *, selected: bool) -> dict[str, Any]:
    status = work.status.value
    agent = work.agent
    return {
        "uri": f"galaris://work/{work.id}",
        "selected": selected,
        "revision": work.revision,
        "label": work.label,
        "objective": work.objective,
        "status": status,
        "paused": work.paused,
        "feedback": work.feedback,
        "last_error": work.last_error,
        "cost": work.cost,
        "effort": work.effort,
        "forced_route": work.forced_route,
        "forced_effort": work.forced_effort,
        "auto_approve": work.auto_approve,
        "attempt_count": work.attempt_count,
        "consecutive_failures": work.consecutive_failures,
        "cancel_requested": work.cancel_requested,
        "next_attempt_at": work.next_attempt_at,
        "lease_expires_at": work.lease_expires_at,
        "parent_uri": (
            f"galaris://work/{work.parent_id}" if work.parent_id is not None else None
        ),
        "source_work_uri": (
            f"galaris://work/{work.source_work_id}"
            if work.source_work_id is not None
            else None
        ),
        "goal_id": work.goal_id,
        "requester_agent_id": work.requester_agent_id,
        "message_platform": work.message_platform,
        "message_group_id": work.message_group_id,
        "created_at": work.created_at,
        "updated_at": work.updated_at,
        "agent": (
            {
                "id": agent.id,
                "code": agent.code,
                "name": f"{agent.first_name} {agent.last_name}".strip(),
                "driver": agent.agent_driver,
            }
            if agent is not None
            else None
        ),
        "messages": work.messages or [],
        "data": work.data or {},
        "dispatch_result": work.dispatch_result,
        "plan": work.plan,
        "execution_result": work.execution_result,
    }


def _attempt_payload(attempt: WorkAttempt) -> dict[str, Any]:
    duration = None
    if attempt.finished_at is not None:
        duration = max(0.0, (attempt.finished_at - attempt.started_at).total_seconds())
    return {
        "id": str(attempt.id),
        "work_uri": f"galaris://work/{attempt.work_id}",
        "attempt_number": attempt.attempt_number,
        "phase": attempt.phase,
        "status": attempt.status,
        "started_at": attempt.started_at,
        "finished_at": attempt.finished_at,
        "duration": duration,
        "retryable": attempt.retryable,
        "error": attempt.error,
        "cost": attempt.cost,
        "data": attempt.data or {},
    }


async def _agent_payload(work: Work) -> tuple[dict[str, Any] | None, list[Any], list[str]]:
    if work.agent_id is None:
        return None, [], []
    agent = await agent_service.get(work.agent_id)
    if agent is None:
        return None, [], []
    policy = resolve_pipeline_policy(agent.agent_driver)
    profile = resolve_tool_profile(agent.agent_driver)
    status = next(
        (item for item in list_driver_statuses() if item.code == agent.agent_driver),
        None,
    )
    standard_llm = await llm_service.get_llm_for_agent(agent)
    high_llm = await llm_service.get_executor_llm_for_effort(agent, "high")
    payload = {
        "id": agent.id,
        "code": agent.code,
        "name": f"{agent.first_name} {agent.last_name}".strip(),
        "driver": agent.agent_driver,
        "personality": agent.personality,
        "job_title": agent.job_title,
        "job_description": agent.job_description,
        "standard_model": (
            {"id": standard_llm.id, "label": standard_llm.label, "model": standard_llm.llm_name}
            if standard_llm is not None
            else None
        ),
        "high_model": (
            {
                "id": high_llm.id,
                "label": high_llm.label,
                "model": high_llm.llm_name,
            }
            if high_llm is not None
            else None
        ),
        "driver_status": (
            {
                "declared": status.declared,
                "enabled": status.enabled,
                "configured": status.configured,
                "ready": status.ready,
                "reason": status.reason,
            }
            if status is not None
            else None
        ),
        "static_pipeline_policy": {
            "use_planner": policy.use_planner,
        },
        "tool_profile": {
            "voice_calling": profile.voice_calling,
            "file_tools": profile.file_tools,
            "console_execution": profile.console_execution,
        },
    }
    tools: list[Any]
    try:
        tools = cast(list[Any], await list_agent_mcp_tools(agent.id))
    except Exception as exc:
        tools = [{"catalog_error": type(exc).__name__}]
    try:
        skills = await skill_service.get_assigned_codes(agent.id)
    except Exception:
        skills = []
    return payload, tools, skills


def _signals(
    root: Work,
    related: list[Work],
    attempts: list[WorkAttempt],
    llm_calls: list[Any],
    process_runs: list[Any],
) -> list[dict[str, Any]]:
    status = root.status.value
    signals: list[dict[str, Any]] = [
        {
            "code": "work_state",
            "severity": "info",
            "message": f"Selected work item is currently {status} (paused={bool(root.paused)}).",
            "evidence": [f"work:{root.id}"],
        }
    ]
    if root.last_error:
        signals.append(
            {
                "code": "work_last_error",
                "severity": "high",
                "message": root.last_error,
                "evidence": [f"work:{root.id}.last_error"],
            }
        )
    execution = root.execution_result if isinstance(root.execution_result, dict) else {}
    execution_success = execution.get("success")
    if status == WorkStatus.SUCCESS.value and execution_success is False:
        signals.append(
            {
                "code": "terminal_result_mismatch",
                "severity": "critical",
                "message": "Work status is SUCCESS while its execution result reports failure.",
                "evidence": [f"work:{root.id}.status", f"work:{root.id}.execution_result"],
            }
        )
    failed_attempts = [
        attempt for attempt in attempts if attempt.status in {"ERROR", "RETRY", "CANCELLED"}
    ]
    if failed_attempts:
        signals.append(
            {
                "code": "attempt_failures",
                "severity": "high",
                "message": f"{len(failed_attempts)} scheduler attempt(s) ended in error, retry, or cancellation.",
                "evidence": [f"attempt:{attempt.id}" for attempt in failed_attempts],
            }
        )
    failed_calls = [call for call in llm_calls if call.status not in {"completed", "cancelled"}]
    if failed_calls:
        signals.append(
            {
                "code": "llm_call_failures",
                "severity": "high",
                "message": f"{len(failed_calls)} LLM call(s) did not complete successfully.",
                "evidence": [f"llm_call:{call.id}" for call in failed_calls],
            }
        )
    length_limited = [call for call in llm_calls if call.finish_reason == "length"]
    if length_limited:
        signals.append(
            {
                "code": "llm_length_limit",
                "severity": "medium",
                "message": f"{len(length_limited)} LLM call(s) stopped because of an output length limit.",
                "evidence": [f"llm_call:{call.id}" for call in length_limited],
            }
        )
    if not llm_calls:
        signals.append(
            {
                "code": "no_llm_trace",
                "severity": "medium",
                "message": "No persisted LLM call is linked to the selected work item graph.",
                "evidence": [f"work:{root.id}"],
            }
        )
    failed_related = [
        work
        for work in related
        if work.status == WorkStatus.ERROR
    ]
    if failed_related:
        signals.append(
            {
                "code": "related_work_failures",
                "severity": "high",
                "message": f"{len(failed_related)} related work(s) ended in ERROR.",
                "evidence": [f"work:{work.id}" for work in failed_related],
            }
        )
    active_processes = [
        run for run in process_runs if run.status not in {"success", "error", "cancelled"}
    ]
    if active_processes:
        signals.append(
            {
                "code": "active_processes",
                "severity": "medium",
                "message": f"{len(active_processes)} related process run(s) are still non-terminal.",
                "evidence": [f"process_run:{run.id}" for run in active_processes],
            }
        )
    return signals


async def build_work_evidence(work_id: UUID) -> WorkEvidenceBundle:
    """Build a bounded live dossier without mutating or replaying the work item."""

    root, related, graph_truncated = await _work_graph(work_id)
    all_work_items = [root, *related]
    work_ids = [work.id for work in all_work_items]
    attempts = list(
        (
            await get_db().scalars(
                select(WorkAttempt)
                .where(WorkAttempt.work_id.in_(work_ids))
                .order_by(WorkAttempt.started_at.asc(), WorkAttempt.attempt_number.asc())
            )
        ).all()
    )
    calls = await llm_call_service.list_calls(
        work_ids=work_ids,
        limit=_MAX_LLM_CALLS,
    )
    serialized_calls = await llm_call_service.serialize_calls(calls)
    process_runs = await process_service.list_for_work_ids(
        work_ids,
        limit=_MAX_PROCESS_RUNS,
    )
    agent, tools, skills = await _agent_payload(root)
    tool_call_count = sum(len(call.tool_calls) for call in serialized_calls)
    has_final_result = bool(root.execution_result) or root.status in {
        WorkStatus.SUCCESS,
        WorkStatus.ERROR,
    }
    coverage = EvidenceCoverage(
        work_count=len(all_work_items),
        attempt_count=len(attempts),
        llm_call_count=len(serialized_calls),
        tool_call_count=tool_call_count,
        process_run_count=len(process_runs),
        has_agent_configuration=agent is not None,
        has_final_result=has_final_result,
        truncated=(
            graph_truncated
            or len(serialized_calls) >= _MAX_LLM_CALLS
            or len(process_runs) >= _MAX_PROCESS_RUNS
        ),
    )
    payload = {
        "selected_work": _work_payload(root, selected=True),
        "related_work_items": [_work_payload(work, selected=False) for work in related],
        "attempts": [_attempt_payload(attempt) for attempt in attempts],
        "llm_calls": [call.model_dump(mode="json") for call in serialized_calls],
        "process_runs": [run.model_dump(mode="json") for run in process_runs],
        "agent_configuration": agent,
        "available_tools": tools,
        "active_skills": skills,
        "current_work_runtime_settings": {
            field: getattr(runtime_settings, field) for field in _RUNTIME_FIELDS
        },
        "deterministic_signals": _signals(
            root,
            related,
            attempts,
            serialized_calls,
            process_runs,
        ),
        "evidence_notes": [
            "The Lab stores only the selected work item identity; this dossier was loaded live from its canonical resource URI.",
            "Current agent capabilities and runtime settings may differ from those at execution time unless the work item trace captured them.",
            "A textual claim is not proof of a tool side effect; use persisted tool calls and process events.",
        ],
    }
    return WorkEvidenceBundle(
        summary=evaluation_service.work_summary(root),
        payload=cast(dict[str, Any], sanitize_evidence(payload)),
        coverage=coverage,
    )
