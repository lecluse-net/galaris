"""Persistence, grouping, review, and querying for failure incidents."""

from __future__ import annotations

from datetime import datetime, timezone
from typing import Any, Collection, cast
from uuid import UUID, uuid4

import logfire
from loguru import logger
from sqlalchemy import Select, case, delete as sa_delete, func, or_, select, update
from sqlalchemy.dialects.postgresql import insert
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.orm import load_only

from core.database import get_db, get_db_session
from core.failure_journal import RunFailureSummary

from .contracts import FailureEvent
from . import native_storage
from .models import FailureIncident, FailureIncidentTrace, FailurePattern
from .sanitizer import categorize_failure, fingerprint_failure, sanitize_trace
from .schemas import FailurePatternUpdate


_REVIEW_STATUSES = frozenset(
    {"new", "triaged", "fix_planned", "resolved", "ignored", "regression"}
)


async def read_taskless_run_failures(run_ids: Collection[UUID]) -> dict[UUID, RunFailureSummary]:
    rows = await get_db().execute(select(FailureIncident.run_uuid, FailureIncident.error_type, FailureIncident.error_message)
        .where(FailureIncident.run_uuid.in_(run_ids), FailureIncident.phase == "agent_run", FailureIncident.task_id.is_(None))
        .order_by(FailureIncident.occurred_at.desc(), FailureIncident.id.desc()))
    summaries: dict[UUID, RunFailureSummary] = {}
    for run_id, error_type, message in rows:
        if run_id is not None:
            summaries.setdefault(run_id, RunFailureSummary(error_type=error_type, message=message))
    return summaries


def _pattern_title(event: FailureEvent) -> str:
    component = event.tool_name or event.model_code or event.provider_code or event.driver_code
    detail = event.error_message.strip().splitlines()[0][:300] if event.error_message.strip() else event.error_type
    return (f"{component}: {detail}" if component else detail)[:500]


def _prepared_trace(trace: dict[str, Any], prior_redactions: list[str] | None = None) -> dict[str, Any]:
    payload, redacted, truncated, content_hash, byte_size = sanitize_trace(trace)
    return {
        "payload": payload, "redacted_fields": sorted(set(prior_redactions or []) | set(redacted)),
        "truncated_fields": truncated, "content_hash": content_hash, "byte_size": byte_size,
    }


def prepare_native_failure(
    event: FailureEvent, previous_trace: dict[str, Any] | None = None,
) -> dict[str, Any] | None:
    if previous_trace is not None:
        payload = cast(dict[str, Any], previous_trace["payload"])
        additions = {key: value for key, value in event.trace.items() if key not in payload}
        if not additions:
            return None
        return _prepared_trace({**payload, **additions}, cast(list[str], previous_trace["redacted_fields"]))
    category = categorize_failure(event)
    return {
        "event": event.model_dump(mode="json", exclude={"trace"}),
        "category": category, "fingerprint": fingerprint_failure(event, category),
        "title": _pattern_title(event), "trace": _prepared_trace(event.trace),
        "has_trace": bool(event.trace),
    }


def notify_native_failure(event: FailureEvent, incident_id: str) -> None:
    category = categorize_failure(event)
    _notify_capture(incident_id, event, category, fingerprint_failure(event, category))


def _notify_capture(incident_id: str, event: FailureEvent, category: str, fingerprint: str) -> None:
    logfire.warning(
        "Failure incident recorded {incident_id}",
        incident_id=incident_id,
        failure_kind=event.kind,
        failure_category=category,
        failure_fingerprint=fingerprint,
        tool_name=event.tool_name,
        provider_code=event.provider_code,
        run_uuid=str(event.run_uuid) if event.run_uuid is not None else None,
    )


def _enrich_existing_incident(
    incident: FailureIncident,
    event: FailureEvent,
) -> None:
    """Fill correlations learned by a later observer of the same invocation."""

    fields = (
        "causal_incident_id",
        "task_id",
        "task_attempt_id",
        "llm_call_id",
        "conversation_round_id",
        "process_run_id",
        "agent_id",
        "run_uuid",
        "driver_code",
        "provider_code",
        "model_code",
        "tool_name",
        "tool_call_external_id",
        "retryable",
        "attempt_number",
        "retry_limit",
        "will_retry",
    )
    for field in fields:
        if getattr(incident, field) is None:
            value = getattr(event, field)
            if value is not None:
                setattr(incident, field, value)


async def record_failure(db: AsyncSession, event: FailureEvent) -> FailureIncident:
    """Append an occurrence and trace exactly once inside the caller transaction."""

    legacy_terminal_key = (
        f"agent-run:{event.run_uuid}:terminal"
        if event.phase == "agent_run" and event.run_uuid is not None
        else None
    )
    await db.execute(
        select(
            func.pg_advisory_xact_lock(
                func.hashtextextended(legacy_terminal_key or event.idempotency_key, 0)
            )
        )
    )
    existing = await db.scalar(
        select(FailureIncident).where(
            FailureIncident.idempotency_key == event.idempotency_key
        )
    )
    if existing is None and legacy_terminal_key and event.task_attempt_id is not None:
        # An installation upgraded between two observations of the same attempt
        # can already have the old run-scoped key. Never reuse it for a new attempt.
        existing = await db.scalar(select(FailureIncident).where(
            FailureIncident.idempotency_key == legacy_terminal_key,
            FailureIncident.task_attempt_id == event.task_attempt_id,
        ))
    if (
        existing is None and event.idempotency_key.startswith("native-tool:")
        and event.run_uuid is not None and event.tool_call_external_id
    ):
        legacy_tool_key = f"tool-call:{event.run_uuid}:{event.tool_call_external_id}"
        await db.execute(select(func.pg_advisory_xact_lock(func.hashtextextended(legacy_tool_key, 0))))
        existing = await db.scalar(select(FailureIncident).where(
            FailureIncident.idempotency_key == legacy_tool_key,
        ))
    if existing is not None:
        _enrich_existing_incident(existing, event)
        trace = await db.get(FailureIncidentTrace, existing.id)
        if trace is not None and event.trace and not trace.truncated_fields:
            additions = {key: value for key, value in event.trace.items() if key not in trace.payload}
            if additions:
                payload, redacted, truncated, content_hash, byte_size = sanitize_trace({
                    **trace.payload, **additions,
                })
                trace.payload = payload
                trace.redacted_fields = sorted(set(trace.redacted_fields) | set(redacted))
                trace.truncated_fields = truncated
                trace.content_hash = content_hash
                trace.byte_size = byte_size
        await db.flush()
        return existing

    category = categorize_failure(event)
    fingerprint = fingerprint_failure(event, category)
    pattern_id = uuid4()
    pattern_statement = (
        insert(FailurePattern)
        .values(
            id=pattern_id,
            fingerprint=fingerprint,
            fingerprint_version=2,
            kind=event.kind,
            category=category,
            title=_pattern_title(event),
            status="new",
            occurrence_count=1,
            first_seen_at=event.occurred_at,
            last_seen_at=event.occurred_at,
        )
        .on_conflict_do_update(
            index_elements=[FailurePattern.fingerprint],
            set_={
                "occurrence_count": FailurePattern.occurrence_count + 1,
                "last_seen_at": func.greatest(
                    FailurePattern.last_seen_at, event.occurred_at
                ),
                "status": case(
                    (FailurePattern.status == "resolved", "regression"),
                    else_=FailurePattern.status,
                ),
                "resolved_at": case(
                    (FailurePattern.status == "resolved", None),
                    else_=FailurePattern.resolved_at,
                ),
                "updated_at": func.now(),
            },
        )
        .returning(FailurePattern.id)
    )
    persisted_pattern_id = (await db.execute(pattern_statement)).scalar_one()
    incident = FailureIncident(
        pattern_id=persisted_pattern_id,
        causal_incident_id=event.causal_incident_id,
        idempotency_key=event.idempotency_key,
        kind=event.kind,
        category=category,
        phase=event.phase,
        severity=event.severity,
        error_type=event.error_type,
        error_code=event.error_code,
        error_message=event.error_message,
        retryable=event.retryable,
        attempt_number=event.attempt_number,
        retry_limit=event.retry_limit,
        will_retry=event.will_retry,
        task_id=event.task_id,
        task_attempt_id=event.task_attempt_id,
        llm_call_id=event.llm_call_id,
        conversation_round_id=event.conversation_round_id,
        process_run_id=event.process_run_id,
        agent_id=event.agent_id,
        run_uuid=event.run_uuid,
        driver_code=event.driver_code,
        provider_code=event.provider_code,
        model_code=event.model_code,
        tool_name=event.tool_name,
        tool_call_external_id=event.tool_call_external_id,
        occurred_at=event.occurred_at,
    )
    db.add(incident)
    await db.flush()
    payload, redacted, truncated, content_hash, byte_size = sanitize_trace(event.trace)
    db.add(
        FailureIncidentTrace(
            incident_id=incident.id,
            payload=payload,
            redacted_fields=redacted,
            truncated_fields=truncated,
            content_hash=content_hash,
            byte_size=byte_size,
        )
    )
    await db.flush()
    _notify_capture(str(incident.id), event, category, fingerprint)
    return incident


async def record_failure_isolated(event: FailureEvent) -> FailureIncident | None:
    """Persist from a long-running runtime without contaminating its primary work."""

    try:
        if native_storage.supported():
            incident_id, inserted = await native_storage.record(event, prepare_native_failure)
            if inserted:
                notify_native_failure(event, str(incident_id))
            async with get_db_session() as db:
                # The public Python port still returns its historic incident
                # model. No ORM writes share this native transaction.
                return await db.get(FailureIncident, incident_id)
        async with get_db_session() as db:
            return await record_failure(db, event)
    except Exception:
        logger.exception(
            "Could not persist failure incident kind={} key={}",
            event.kind,
            event.idempotency_key,
        )
        return None


async def mark_run_recovered(run_uuid: UUID) -> int:
    """Mark earlier failures from a run that ultimately produced a success."""

    now = datetime.now(timezone.utc)
    recovered_ids = list(
        (
            await get_db().scalars(
                update(FailureIncident)
                .where(
                    FailureIncident.run_uuid == run_uuid,
                    FailureIncident.recovered_at.is_(None),
                )
                .values(recovered_at=now)
                .returning(FailureIncident.id)
            )
        ).all()
    )
    await get_db().flush()
    return len(recovered_ids)


async def mark_run_recovered_isolated(run_uuid: UUID) -> int:
    """Apply recovery from a driver root that has no database transaction."""

    try:
        async with get_db_session():
            return await mark_run_recovered(run_uuid)
    except Exception:
        logger.exception("Could not mark failure incidents recovered for run={}", run_uuid)
        return 0


def _incident_filters(
    query: Select[Any],
    *,
    kind: str | None,
    category: str | None,
    recovered: bool | None,
    search: str | None,
    agent_ids: Collection[int] | None,
    occurred_from: datetime | None = None,
    occurred_until: datetime | None = None,
) -> Select[Any]:
    if occurred_from is not None:
        query = query.where(FailureIncident.occurred_at >= occurred_from)
    if occurred_until is not None:
        query = query.where(FailureIncident.occurred_at <= occurred_until)
    if kind:
        query = query.where(FailureIncident.kind == kind)
    if category:
        query = query.where(FailureIncident.category == category)
    if recovered is True:
        query = query.where(FailureIncident.recovered_at.is_not(None))
    elif recovered is False:
        query = query.where(FailureIncident.recovered_at.is_(None))
    if search:
        needle = f"%{search.strip()}%"
        query = query.where(
            or_(
                FailureIncident.error_message.ilike(needle),
                FailureIncident.error_type.ilike(needle),
                FailureIncident.tool_name.ilike(needle),
                FailureIncident.provider_code.ilike(needle),
                FailureIncident.model_code.ilike(needle),
            )
        )
    if agent_ids is not None:
        query = query.where(FailureIncident.agent_id.in_(agent_ids))
    return query


async def list_incidents(
    *,
    page: int,
    page_size: int,
    kind: str | None = None,
    category: str | None = None,
    recovered: bool | None = None,
    search: str | None = None,
    agent_ids: Collection[int] | None = None,
    occurred_from: datetime | None = None,
    occurred_until: datetime | None = None,
) -> tuple[list[tuple[FailureIncident, FailurePattern]], int]:
    count_query = _incident_filters(
        select(func.count(FailureIncident.id)),
        kind=kind,
        category=category,
        recovered=recovered,
        search=search,
        agent_ids=agent_ids,
        occurred_from=occurred_from,
        occurred_until=occurred_until,
    )
    total = int((await get_db().scalar(count_query)) or 0)
    query = _incident_filters(
        select(FailureIncident, FailurePattern).options(load_only(
            FailurePattern.id, FailurePattern.status, FailurePattern.occurrence_count,
            raiseload=True,
        )).join(
            FailurePattern, FailurePattern.id == FailureIncident.pattern_id
        ),
        kind=kind,
        category=category,
        recovered=recovered,
        search=search,
        agent_ids=agent_ids,
        occurred_from=occurred_from,
        occurred_until=occurred_until,
    )
    rows = (
        await get_db().execute(
            query.order_by(
                FailureIncident.occurred_at.desc(), FailureIncident.id.desc()
            )
            .offset((page - 1) * page_size)
            .limit(page_size)
        )
    ).all()
    return [(incident, pattern) for incident, pattern in rows], total


async def list_recent_incidents(
    *, page_size: int,
) -> tuple[list[FailureIncident], int]:
    """Read only the compact journal fields; detailed diagnostics stay on demand."""
    total = int(await get_db().scalar(select(func.count(FailureIncident.id))) or 0)
    rows = await get_db().scalars(
        select(FailureIncident)
        .options(load_only(
            FailureIncident.id, FailureIncident.kind,
            FailureIncident.recovered_at, FailureIncident.occurred_at,
            raiseload=True,
        ))
        .order_by(FailureIncident.occurred_at.desc(), FailureIncident.id.desc())
        .limit(page_size)
    )
    return list(rows), total


async def get_incident(
    incident_id: UUID,
    *,
    agent_ids: Collection[int] | None = None,
) -> tuple[FailureIncident, FailurePattern, FailureIncidentTrace] | None:
    query = (
        select(FailureIncident, FailurePattern, FailureIncidentTrace)
        .join(FailurePattern, FailurePattern.id == FailureIncident.pattern_id)
        .join(
            FailureIncidentTrace,
            FailureIncidentTrace.incident_id == FailureIncident.id,
        )
        .where(FailureIncident.id == incident_id)
    )
    if agent_ids is not None:
        query = query.where(FailureIncident.agent_id.in_(agent_ids))
    row = (await get_db().execute(query)).one_or_none()
    return cast(tuple[FailureIncident, FailurePattern, FailureIncidentTrace], row) if row else None


async def list_patterns(
    *,
    page: int,
    page_size: int,
    status: str | None = None,
    kind: str | None = None,
    search: str | None = None,
) -> tuple[list[FailurePattern], int]:
    query = select(FailurePattern)
    count_query = select(func.count(FailurePattern.id))
    conditions: list[Any] = []
    if status:
        conditions.append(FailurePattern.status == status)
    if kind:
        conditions.append(FailurePattern.kind == kind)
    if search:
        needle = f"%{search.strip()}%"
        conditions.append(
            or_(
                FailurePattern.title.ilike(needle),
                FailurePattern.diagnosis.ilike(needle),
                FailurePattern.root_cause.ilike(needle),
                FailurePattern.remediation.ilike(needle),
            )
        )
    if conditions:
        query = query.where(*conditions)
        count_query = count_query.where(*conditions)
    total = int((await get_db().scalar(count_query)) or 0)
    rows = list(
        (
            await get_db().scalars(
                query.order_by(
                    FailurePattern.last_seen_at.desc(), FailurePattern.id.desc()
                )
                .offset((page - 1) * page_size)
                .limit(page_size)
            )
        ).all()
    )
    return rows, total


async def update_pattern(
    pattern_id: UUID, data: FailurePatternUpdate
) -> FailurePattern | None:
    pattern = await get_db().get(FailurePattern, pattern_id)
    if pattern is None:
        return None
    values = data.model_dump(exclude_unset=True, exclude_none=True)
    status = values.get("status")
    if status is not None and status not in _REVIEW_STATUSES:
        raise ValueError(f"Unsupported incident status: {status}")
    for key, value in values.items():
        setattr(pattern, key, value)
    if status == "resolved":
        pattern.resolved_at = datetime.now(timezone.utc)
    elif status is not None:
        pattern.resolved_at = None
    await get_db().commit()
    await get_db().refresh(pattern)
    return pattern


async def cleanup_all() -> None:
    """Permanently empty the failure journal and its review patterns."""

    db = get_db()
    await db.execute(sa_delete(FailureIncidentTrace))
    await db.execute(sa_delete(FailureIncident))
    await db.execute(sa_delete(FailurePattern))
    await db.commit()


__all__ = [
    "cleanup_all",
    "get_incident",
    "list_incidents",
    "list_recent_incidents",
    "list_patterns",
    "mark_run_recovered",
    "mark_run_recovered_isolated",
    "record_failure",
    "record_failure_isolated",
    "update_pattern",
]
