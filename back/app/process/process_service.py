"""Business-process logic independent from concrete process engines."""

from __future__ import annotations

from collections.abc import Awaitable, Callable, Collection
import asyncio
import hashlib
import json
import mimetypes
import secrets
from datetime import datetime, timedelta, timezone
from functools import wraps
from pathlib import Path
from typing import TYPE_CHECKING, Any, Optional, ParamSpec, Sequence, cast
from uuid import UUID, uuid4

from loguru import logger
from app.agent import AgentManagementScope
from pydantic import ValidationError
from sqlalchemy import DateTime, Select, String, case, cast as sa_cast, func, or_, and_, select, true, false, update
from sqlalchemy.sql.elements import ColumnElement
from sqlalchemy.orm import defer
from sqlalchemy.exc import IntegrityError, InvalidRequestError

from core import settings, websocket
from core.database import get_db
from core.util import BufferedAdmissionDeferred
from core.i18n import render_prompt, tr
from core.params import runtime_settings
from app.services import ServiceModel
from app.services.facade import AuthorizationClosed, AuthorizationSuspended, continued_deferred_dispatch

from . import metrics, registry
from .checkpoints import LaunchSnapshot
from .retry_planning import RetryCheckpoint
from .engine import IntegratedProcessEngine, ProcessEngineError
from .models import (
    ProcessDefinition,
    ProcessMessageDispatch,
    ProcessRun,
    ProcessRunEvent,
    ProcessSignalStartDelivery,
    ProcessStartJob,
)
from .wait_events import ProcessSignal
from .parallel_starts import ParallelStartReceipt, parallel_start_receipt, stage_parallel_start, validate_parallel_start
from .sanitizer import sanitize
from .schemas import (
    EngineRunSnapshot,
    EngineRunReference,
    ProcessAnalysis,
    ProcessCallbackEvent,
    ProcessDefinitionCreate,
    ProcessDefinitionUpdate,
    ProcessFileInput,
    ProcessFileRef,
    ProcessRunDetail,
    ProcessRunEventRead,
    ProcessRunRead,
    ProcessStartPayload,
    ProcessStartResponse,
    ProcessEngineHealth,
    ProcessLLMCallRead,
    ProcessOperationsRead,
)

if TYPE_CHECKING:
    from .bpmn_call_io import IOSpecification
    from .bpmn_calls import CallOutputs, FrozenCall
    from .bpmn_collaboration import MessageRoute, ParticipantReference
    from .message_dispatch import ConversationStartReceipt, StoredCorrelation

TERMINAL_STATUSES = frozenset({"success", "error", "cancelled"})
PROCESS_FILE_MAX_BYTES = 512 * 1024 * 1024
TRANSITIONS: dict[str, frozenset[str]] = {
    "queued": frozenset({"running", "waiting", "success", "error", "cancelled", "unknown"}),
    "running": frozenset({"waiting", "success", "error", "cancelling", "cancelled", "unknown"}),
    "waiting": frozenset({"queued", "running", "success", "error", "cancelling", "cancelled", "unknown"}),
    "unknown": frozenset({"running", "waiting", "success", "error", "cancelling", "cancelled"}),
    "cancelling": frozenset({"cancelled", "success", "error"}),
    "success": frozenset(),
    "error": frozenset(),
    "cancelled": frozenset(),
}


def can_transition(current: str, target: str) -> bool:
    return current == target or target in TRANSITIONS.get(current, frozenset())


def _utcnow() -> datetime:
    return datetime.now(timezone.utc)


def _json_fingerprint(process_id: int, input_data: dict[str, Any], files: list[dict[str, Any]],
                      start_event_id: str | None = None, *, called_process: bool = False,
                      bpmn_input_set: int | None = None, bpmn_participant: ParticipantReference | None = None) -> str:
    stable_files = [
        {"uri": item.get("uri"), "runtime": item.get("runtime"), "size": item.get("size")}
        for item in files
    ]
    invocation: dict[str, object] = {"process_id": process_id, "input": input_data, "files": stable_files}
    if called_process:
        invocation["called_process"] = True
    if start_event_id is not None:
        invocation["start_event_id"] = start_event_id
    if bpmn_input_set is not None:
        invocation["bpmn_input_set"] = bpmn_input_set
    if bpmn_participant is not None:
        invocation["bpmn_participant"] = bpmn_participant.model_dump(mode="json")
    raw = json.dumps(
        invocation,
        ensure_ascii=False,
        sort_keys=True,
        separators=(",", ":"),
        default=str,
    )
    return hashlib.sha256(raw.encode("utf-8")).hexdigest()


async def _sanitize(value: Any) -> Any:
    return sanitize(value, max_bytes=runtime_settings.PROCESS_SANITIZE_MAX_BYTES)


async def _append_event(
    run: ProcessRun,
    event_type: str,
    *,
    source: str = "galaris",
    event_id: str | None = None,
    payload: dict[str, Any] | None = None,
) -> ProcessRunEvent:
    event = ProcessRunEvent(
        run_id=run.id,
        event_id=event_id,
        source=source,
        event_type=event_type,
        payload=cast(dict[str, Any], await _sanitize(payload or {})),
    )
    get_db().add(event)
    return event


async def _transition(
    run: ProcessRun,
    target: str,
    *,
    event_type: str,
    source: str = "galaris",
    payload: dict[str, Any] | None = None,
) -> bool:
    accepted = run.status not in TERMINAL_STATUSES and can_transition(run.status, target)
    if target == "queued" and run.status == "waiting":
        from .input_preparation import waiting_for_inputs
        accepted = accepted and waiting_for_inputs(run)
    await _append_event(
        run,
        event_type,
        source=source,
        payload={**(payload or {}), "from": run.status, "to": target, "accepted": accepted},
    )
    if not accepted or target == run.status:
        return accepted
    previous = run.status
    run.status = target
    now = _utcnow()
    run.engine_metadata = {**(run.engine_metadata or {}), "last_state_change_at": now.isoformat()}
    if target in {"running", "waiting"} and run.started_at is None:
        run.started_at = now
    if target in TERMINAL_STATUSES:
        run.finished_at = now
        if run.started_at is not None:
            metrics.observe(
                "process_run_duration_seconds",
                max(0.0, (now - run.started_at).total_seconds()),
                process_code=str(run.launch_snapshot.get("workflow_id") or run.process_id),
            )
    logger.bind(
        run_id=str(run.id), engine_code=run.engine_code,
        engine_run_id=run.engine_run_id, launcher_agent_id=run.launcher_agent_id,
        correlation_id=run.correlation_id,
    ).info("Process transition {} -> {} accepted={}", previous, target, accepted)
    return True


async def get_definition(process_id: int, *, for_update: bool = False) -> Optional[ProcessDefinition]:
    query = select(ProcessDefinition).where(ProcessDefinition.id == process_id).execution_options(populate_existing=True)
    if for_update:
        query = query.with_for_update()
    return await get_db().scalar(query)


async def get_definition_by_workflow_id(
    workflow_id: str,
    *,
    agent_ids: Collection[int] | None = None,
) -> Optional[ProcessDefinition]:
    query = select(ProcessDefinition).where(
        ProcessDefinition.engine_process_id == workflow_id
    )
    if agent_ids is not None:
        query = query.where(ProcessDefinition.agent_id.in_(agent_ids))
    result = await get_db().execute(query)
    return result.scalar_one_or_none()


async def list_definitions(
    *,
    agent_id: int | None = None,
    limit: int = 500,
    agent_ids: Collection[int] | None = None,
    assigned_only: bool = False,
) -> list[ProcessDefinition]:
    query = select(ProcessDefinition)
    if agent_id is not None:
        query = query.where(ProcessDefinition.agent_id == agent_id)
    if agent_ids is not None:
        query = query.where(
            or_(
                false() if assigned_only else ProcessDefinition.agent_id.is_(None),
                ProcessDefinition.agent_id.in_(agent_ids),
            )
        )
    query = query.order_by(ProcessDefinition.label).limit(max(1, min(limit, 500)))
    return list((await get_db().execute(query)).scalars().all())


async def has_process_definitions(
    *, agent_ids: Collection[int] | None = None
) -> bool:
    """Return whether at least one active process definition is in scope."""
    query = ProcessDefinition.histo_filter(select(ProcessDefinition.id))
    if agent_ids is not None:
        query = query.where(
            or_(
                ProcessDefinition.agent_id.is_(None),
                ProcessDefinition.agent_id.in_(agent_ids),
            )
        )
    result = await get_db().execute(query.limit(1))
    return result.scalar_one_or_none() is not None


async def list_process_tools() -> list[ServiceModel]:
    query = select(ServiceModel).where(ServiceModel.code.in_(registry.codes())).order_by(ServiceModel.label)
    return list((await get_db().execute(query)).scalars().all())


async def get_process_tool_by_code(service_code: str) -> ServiceModel:
    """Resolve one configured process engine from its stable tool code."""
    code = service_code.strip()
    if not code:
        raise ValueError(await tr("process.errors.engine_code_required"))
    tool = (
        await get_db().execute(select(ServiceModel).where(ServiceModel.code == code))
    ).scalar_one_or_none()
    if tool is None:
        raise LookupError(await tr("process.errors.tool_not_found"))
    registry.get(tool.code)
    return tool


async def get_tool_health(service_code: str) -> ProcessEngineHealth:
    return await registry.get(service_code).health()


async def get_operations(
    *, agent_ids: Collection[int] | None = None
) -> ProcessOperationsRead:
    db = get_db()
    now = _utcnow()
    status_query = select(
        ProcessRun.status, func.count(ProcessRun.id)
    ).group_by(ProcessRun.status)
    if agent_ids is not None:
        status_query = status_query.where(ProcessRun.launcher_agent_id.in_(agent_ids))
    status_rows = (await db.execute(status_query)).all()
    pending_query = (
        select(func.count(ProcessStartJob.id), func.min(ProcessStartJob.created_at))
        .join(ProcessRun, ProcessRun.id == ProcessStartJob.run_id)
        .where(ProcessStartJob.status == "pending")
    )
    if agent_ids is not None:
        pending_query = pending_query.where(ProcessRun.launcher_agent_id.in_(agent_ids))
    pending_row = (
        await db.execute(pending_query)
    ).one()
    stale_cutoff = now - timedelta(
        seconds=max(
            runtime_settings.PROCESS_REFRESH_STALENESS_SECONDS * 3,
            runtime_settings.PROCESS_START_TIMEOUT_SECONDS * 2,
            60,
        )
    )
    stale_query = select(func.count(ProcessRun.id)).where(
                ProcessRun.status.in_({"running", "waiting", "unknown", "cancelling"}),
                func.coalesce(ProcessRun.updated_at, ProcessRun.created_at) <= stale_cutoff,
            )
    if agent_ids is not None:
        stale_query = stale_query.where(ProcessRun.launcher_agent_id.in_(agent_ids))
    stale_active = int((await db.execute(stale_query)).scalar_one())
    failed_query = select(func.count(ProcessRun.id)).where(
                ProcessRun.status == "error",
                ProcessRun.created_at >= now - timedelta(days=1),
            )
    if agent_ids is not None:
        failed_query = failed_query.where(ProcessRun.launcher_agent_id.in_(agent_ids))
    failed_last_24h = int((await db.execute(failed_query)).scalar_one())
    oldest = pending_row[1]
    oldest_seconds = max(0.0, (now - oldest).total_seconds()) if oldest else None
    return ProcessOperationsRead(
        status_counts={str(status): int(count) for status, count in status_rows},
        pending_start_jobs=int(pending_row[0] or 0),
        stale_active_runs=stale_active,
        failed_last_24h=failed_last_24h,
        oldest_pending_job_seconds=oldest_seconds,
        checked_at=now,
    )


async def _validate_agent(agent_id: int | None) -> None:
    if agent_id is None:
        return
    from app.agent import Agent

    if await get_db().get(Agent, agent_id) is None:
        raise LookupError(await tr("process.errors.agent_not_found"))


async def _process_tool(service_id: int) -> ServiceModel:
    tool = await get_db().get(ServiceModel, service_id)
    if tool is None:
        raise LookupError(await tr("process.errors.tool_not_found"))
    registry.get(tool.code)
    return tool


async def create_definition(data: ProcessDefinitionCreate) -> ProcessDefinition:
    tool = await _process_tool(data.service_id)
    if tool.code == "galaris":
        raise ValueError("Create internal BPMN definitions through the Process contract")
    await _validate_agent(data.agent_id)
    existing_engine_process = (
        await get_db().execute(
            select(ProcessDefinition.id).where(
                ProcessDefinition.service_id == data.service_id,
                ProcessDefinition.engine_process_id == data.engine_process_id,
            )
        )
    ).scalar_one_or_none()
    if existing_engine_process is not None:
        raise ValueError(await tr("process.errors.already_linked"))
    record = ProcessDefinition(**data.model_dump())
    db = get_db()
    db.add(record)
    await db.commit()
    await db.refresh(record)
    return record


async def update_definition(
    process_id: int, data: ProcessDefinitionUpdate
) -> Optional[ProcessDefinition]:
    record = await get_definition(process_id)
    if record is None:
        return None
    changes = data.model_dump(exclude_unset=True)
    if record.code is not None:
        raise ValueError("Internal definitions are edited through their Process contract")
    for required_field in ("service_id", "engine_process_id", "label"):
        if required_field in changes and changes[required_field] is None:
            raise ValueError(f"{required_field} cannot be null")
    if "service_id" in changes:
        tool = await _process_tool(cast(int, changes["service_id"]))
        if tool.code == "galaris":
            raise ValueError("Internal definitions are created through their Process contract")
    if "agent_id" in changes:
        await _validate_agent(cast(int | None, changes["agent_id"]))

    service_id = cast(int, changes.get("service_id", record.service_id))
    engine_process_id = cast(
        str,
        changes.get("engine_process_id", record.engine_process_id),
    )
    duplicate_id = (
        await get_db().execute(
            select(ProcessDefinition.id).where(
                ProcessDefinition.service_id == service_id,
                ProcessDefinition.engine_process_id == engine_process_id,
                ProcessDefinition.id != process_id,
            )
        )
    ).scalar_one_or_none()
    if duplicate_id is not None:
        raise ValueError(await tr("process.errors.already_linked"))

    for key, value in changes.items():
        setattr(record, key, value)
    await get_db().commit()
    await get_db().refresh(record)
    return record


async def delete_definition(process_id: int) -> bool:
    record = await get_definition(process_id)
    if record is None:
        return False
    if record.code is not None:
        record.archived = True
    else:
        record.soft_delete()
    await get_db().commit()
    return True


async def list_for_agent(agent_id: int) -> list[dict[str, Any]]:
    query = (
        select(ProcessDefinition)
        .where(
            agent_definition_access(agent_id),
            ProcessDefinition.archived.is_(False),
            ~ProcessDefinition.engine_process_id.startswith("agent_admin:"),
        )
        .order_by(ProcessDefinition.label)
    )
    rows = (await get_db().execute(query)).scalars().all()
    return [
        {
            "definition_id": process.id,
            "workflow_id": process.engine_process_id,
            "process_code": process.code,
            "resource_uri": process_resource_uri(process),
            "label": process.label,
            "description": process.description,
            "service_id": process.service_id,
        }
        for process in rows
    ]


def process_resource_uri(definition: ProcessDefinition) -> str:
    from urllib.parse import quote

    if definition.code is not None:
        return "galaris://processes/" + quote(definition.code, safe="")
    return "galaris://process/" + quote(definition.engine_process_id, safe="!$&'()*+,-.;=@_~:")


async def list_resource_definitions_for_agent(
    agent_id: int,
    *,
    query: str = "",
    offset: int = 0,
    limit: int = 100,
    management_scope: "AgentManagementScope | None" = None,
) -> list[ProcessDefinition]:
    """Return one bounded page of definitions visible to an agent."""

    from .native_access import administrative_definition_clause
    administrative = await administrative_definition_clause(management_scope or agent_id)
    statement = select(ProcessDefinition).where(
        or_(agent_definition_access(agent_id, management_scope),
            and_(ProcessDefinition.code.is_not(None), administrative)),
        ProcessDefinition.archived.is_(False),
        ~ProcessDefinition.engine_process_id.startswith("agent_admin:"),
    )
    normalized_query = query.strip()
    if normalized_query:
        pattern = f"%{normalized_query}%"
        statement = statement.where(
            or_(
                ProcessDefinition.engine_process_id.ilike(pattern),
                ProcessDefinition.label.ilike(pattern),
                ProcessDefinition.description.ilike(pattern),
            )
        )
    statement = (
        statement.order_by(
            ProcessDefinition.label,
            ProcessDefinition.engine_process_id,
        )
        .offset(max(0, offset))
        .limit(max(1, min(limit, 501)))
    )
    return list((await get_db().execute(statement)).scalars().all())


async def get_for_agent(agent_id: int, workflow_id: str, *, include_archived: bool = False,
                        definition_id: int | None = None) -> Optional[ProcessDefinition]:
    result = await get_db().execute(
        select(ProcessDefinition).where(
            agent_definition_access(agent_id),
            ProcessDefinition.engine_process_id == workflow_id,
            true() if definition_id is None else ProcessDefinition.id == definition_id,
            true() if include_archived else ProcessDefinition.archived.is_(False),
        )
    )
    return result.scalar_one_or_none()


def agent_definition_access(agent_id: int, management_scope: "AgentManagementScope | None" = None) -> ColumnElement[bool]:
    from .native_access import accessible_clause
    return or_(
        and_(ProcessDefinition.code.is_(None), ProcessDefinition.agent_id == agent_id),
        accessible_clause(management_scope or agent_id),
    )


async def resolve_engine_run(
    workflow_id: str,
    engine_run_id: str,
    *,
    agent_ids: Collection[int] | None = None,
) -> ProcessRun:
    process = await get_definition_by_workflow_id(
        workflow_id,
        agent_ids=agent_ids,
    )
    if process is None or process.agent_id is None:
        raise LookupError(await tr("process.errors.workflow_without_agent"))
    tool = await _process_tool(process.service_id)

    existing = (
        await get_db().execute(
            select(ProcessRun).where(
                ProcessRun.engine_code == tool.code,
                ProcessRun.engine_run_id == engine_run_id,
            )
        )
    ).scalar_one_or_none()
    if existing is not None:
        if existing.process_id != process.id:
            raise PermissionError(await tr("process.errors.wrong_workflow"))
        return existing

    correlation_id = f"{tool.code}:{workflow_id}:{engine_run_id}"
    snapshot = await registry.get(tool.code).get_run(EngineRunReference(
        id=uuid4(),
        engine_run_id=engine_run_id,
        correlation_id=correlation_id,
    ))
    raw_workflow_id = snapshot.raw.get("workflowId")
    if raw_workflow_id is not None and str(raw_workflow_id) != workflow_id:
        raise PermissionError(await tr("process.errors.wrong_workflow"))

    run = ProcessRun(
        process_id=process.id,
        launcher_agent_id=process.agent_id,
        launch_snapshot={
            "version": 1,
            "workflow_id": workflow_id,
            "process_label": process.label,
            "service_code": tool.code,
        },
        engine_code=tool.code,
        engine_run_id=engine_run_id,
        correlation_id=correlation_id,
        callback_token=secrets.token_urlsafe(42)[:64],
        status=snapshot.status,
        input={},
        output=cast(Optional[dict[str, Any]], await _sanitize(snapshot.output)),
        raw_snapshot=cast(Optional[dict[str, Any]], await _sanitize(snapshot.raw)),
        error_code=snapshot.error.code if snapshot.error else None,
        error_message=(
            str(await _sanitize(snapshot.error.message))
            if snapshot.error
            else None
        ),
    )
    get_db().add(run)
    # Rollback expires ORM attributes; retain the ownership values needed to
    # resolve a concurrent insertion without triggering implicit async I/O.
    process_id, engine_code = process.id, tool.code
    try:
        await get_db().commit()
    except IntegrityError:
        await get_db().rollback()
        concurrent = (
            await get_db().execute(
                select(ProcessRun).where(
                    ProcessRun.engine_code == engine_code,
                    ProcessRun.engine_run_id == engine_run_id,
                )
            )
        ).scalar_one()
        if concurrent.process_id != process_id:
            raise PermissionError(await tr("process.errors.wrong_workflow"))
        return concurrent
    await get_db().refresh(run)
    return run


async def validate_file_references(agent_id: int, run_id: UUID, files: Sequence[ProcessFileInput]) -> None:
    if len(files) > 500:
        raise ValueError("A run accepts at most 500 file references")
    async with asyncio.timeout(10):
        await _resolve_files(agent_id, "internal", files, run_id=run_id, references_only=True)


async def _resolve_files(
    agent_id: int,
    runtime: str,
    files: Sequence[ProcessFileInput],
    *,
    run_id: UUID,
    task_id: UUID | None = None,
    references_only: bool = False,
) -> list[ProcessFileRef]:
    from app.file_share import (
        ResourceContext,
        parse_resource_uri,
        resource_info,
    )

    expires_at = _utcnow() + timedelta(seconds=runtime_settings.PROCESS_FILE_REF_TTL_SECONDS)
    base_url = (runtime_settings.PROCESS_GALARIS_BASE_URL or settings.APP_HOST).rstrip("/")
    result: list[ProcessFileRef] = []
    for request_file in files:
        raw_uri = request_file.uri.strip()
        if "://" not in raw_uri:
            raise ValueError(
                render_prompt(await tr("process.errors.resource_uri_invalid"), uri=raw_uri)
            )
        try:
            resource_uri = str(parse_resource_uri(raw_uri))
        except ValueError as exc:
            raise ValueError(
                render_prompt(await tr("process.errors.resource_uri_invalid"), uri=raw_uri)
            ) from exc
        resource_ctx = ResourceContext(
            agent_id=agent_id,
            runtime=cast(Any, runtime),
            task_id=task_id,
        )
        console_resource = None
        try:
            if parse_resource_uri(resource_uri).scheme == "console":
                from app.console import build_run_resource

                console_resource = await build_run_resource(agent_id)
                resource_ctx = ResourceContext(
                    agent_id=agent_id,
                    runtime=cast(Any, runtime),
                    task_id=task_id,
                    console_resource=console_resource,
                )
            descriptor = await resource_info(resource_ctx, resource_uri)
            if descriptor.is_collection:
                raise IsADirectoryError(resource_uri)
            size = descriptor.size
            if size is None and not references_only:
                from tempfile import TemporaryDirectory

                from app.file_share import materialize_resource

                with TemporaryDirectory(prefix="galaris_process_probe_") as directory:
                    materialized = await materialize_resource(
                        resource_ctx,
                        resource_uri,
                        Path(directory) / "source",
                        max_bytes=PROCESS_FILE_MAX_BYTES,
                    )
                    size = materialized.size
            if size is not None and size > PROCESS_FILE_MAX_BYTES and not references_only:
                raise ValueError(
                    render_prompt(
                        await tr("process.errors.resource_too_large"),
                        uri=resource_uri,
                        max_bytes=PROCESS_FILE_MAX_BYTES,
                    )
                )
        finally:
            if console_resource is not None:
                await console_resource.close()
        filename = descriptor.name or Path(parse_resource_uri(resource_uri).decoded_locator).name
        content_type = (
            descriptor.media_type
            or mimetypes.guess_type(filename)[0]
            or "application/octet-stream"
        )
        file_id = uuid4().hex
        result.append(ProcessFileRef(
            id=file_id,
            slot=request_file.slot,
            uri=resource_uri,
            runtime=cast(Any, runtime),
            task_id=task_id,
            filename=filename,
            content_type=content_type,
            size=size,
            description=request_file.description,
            download_url=f"{base_url}/api/processes/runs/{run_id}/files/{file_id}",
            expires_at=expires_at,
        ))
    return result


async def _tracking_message(run_id: UUID) -> str:
    return render_prompt(await tr("process.tracking"), run_id=run_id)


async def _start_response(
    run: ProcessRun, process: ProcessDefinition, *, deduplicated: bool
) -> ProcessStartResponse:
    return ProcessStartResponse(
        run_id=run.id,
        status=cast(Any, run.status),
        workflow_id=process.engine_process_id,
        tool=run.engine_code,
        engine_run_id=run.engine_run_id,
        deduplicated=deduplicated,
        tracking_message=await _tracking_message(run.id),
    )


async def _ensure_process_wait(run: ProcessRun, process: ProcessDefinition) -> None:
    current = await get_run(run.id)
    if current is None or current.await_task_id is not None or current.task_id is None:
        return
    from app.task import collab, task_service

    parent = await task_service.get_by_id(current.task_id)
    if parent is None:
        return
    wait_task = await collab.dispatch_process_wait(
        parent=parent,
        run_id=current.id,
        process_label=process.label,
        timeout_seconds=None if process.code is not None else runtime_settings.PROCESS_WAIT_MAX_SECONDS,
    )
    locked = await _locked_run(current.id)
    if locked is None:
        return
    locked.await_task_id = wait_task.id
    await get_db().commit()
    # A very fast run may finish before its wait link is persisted. Resolving it
    # here keeps the outcome monotonic and idempotent.
    if locked.status in TERMINAL_STATUSES:
        await collab.resolve_process_await(
            await_task_id=wait_task.id,
            process_label=process.label,
            run_id=locked.id,
            status=locked.status,
            output=locked.output,
            error=locked.error_message,
        )


async def admit_process(
    *,
    agent_id: int,
    workflow_id: str,
    input_data: dict[str, Any],
    files: Sequence[ProcessFileInput] = (),
    wait_for_completion: bool = False,
    idempotency_key: str | None = None,
    task_id: UUID | None = None,
    task_tool_operation: UUID | None = None,
    runtime: str = "internal",
    requester_user_id: int | None = None,
    conversation_user_id: int | None = None,
    parent_run_id: UUID | None = None,
    root_run_id: UUID | None = None,
    caller_node_attempt_id: UUID | None = None,
    typed_input: bool = False,
    external_input: bool = False,
    input_origins: dict[str, dict[str, Any]] | None = None,
    start_event_id: str | None = None,
    actor_assignments: dict[str, int] | None = None,
    bpmn_participant: ParticipantReference | None = None,
    start_message: ProcessSignal | None = None,
    start_message_route: MessageRoute | None = None,
    message_dispatch: ProcessMessageDispatch | None = None,
    start_signal: ProcessSignal | None = None,
    signal_delivery: ProcessSignalStartDelivery | None = None,
    message_retry_from: ProcessRun | None = None,
    _called_process: FrozenCall | None = None,
    _call_interface: IOSpecification | None = None,
    _call_input_set: int | None = None,
    _call_outputs: CallOutputs | None = None,
    _retry_checkpoint: RetryCheckpoint | None = None,
    _parallel_start_replay: ProcessRun | None = None,
    _scheduled_definition_id: int | None = None,
    _calendar_trigger: bool = False,
    _scheduled_by_agent: bool = False,
) -> ProcessStartResponse | None:
    """Admit a run, or durably receive one trigger of a pending Parallel Multiple Start."""
    if task_tool_operation is not None and task_id is None:
        raise ValueError("An MCP launch operation requires an owning Task")
    inherited_call = _called_process is not None and parent_run_id is not None
    if idempotency_key and idempotency_key.strip().startswith("bpmn-parallel-start:"):
        raise ValueError("This invocation identity is reserved for BPMN Parallel Multiple starts")
    if not _calendar_trigger and idempotency_key and idempotency_key.strip().startswith("calendar-trigger:"):
        raise ValueError("This invocation identity is reserved for Calendar launches")
    if inherited_call and (caller_node_attempt_id is None or idempotency_key != f"process-node:{caller_node_attempt_id}"):
        raise ValueError("A BPMN Call Activity requires an admitted activity attempt")
    if start_message is not None and (start_event_id is None or start_message.message_ref is None):
        raise ValueError("A Message start requires a selected event and a BPMN Message")
    if start_message_route is not None and (start_message is None or not start_message_route.instantiates
            or start_message_route.target_node != start_event_id or start_message_route.message_ref != start_message.message_ref
            or start_message_route.target_requires_participant and start_message_route.target_pool != bpmn_participant):
        raise ValueError("The BPMN Message route does not match the selected Start Event")
    if message_dispatch is not None:
        if start_message is None or start_message.event_id != message_dispatch.id or message_dispatch.delivered_at is not None:
            raise ValueError("Cannot admit a process from this Message delivery")
        idempotency_key = f"bpmn-message:{message_dispatch.id}"
    elif idempotency_key is not None and idempotency_key.strip().startswith("bpmn-message:"):
        raise ValueError("This invocation identity is reserved for BPMN Message deliveries")
    if start_signal is not None and (start_event_id is None or start_signal.signal_ref is None or start_message is not None):
        raise ValueError("A Signal start requires a selected event and a qualified BPMN Signal")
    if signal_delivery is not None:
        if (start_signal is None or start_signal.event_id != signal_delivery.id or signal_delivery.settled_at is not None
                or start_event_id != signal_delivery.target_node_key):
            raise ValueError("Cannot admit a process from this Signal delivery")
        idempotency_key = f"bpmn-signal:{signal_delivery.id}"
    elif idempotency_key is not None and idempotency_key.strip().startswith("bpmn-signal:"):
        raise ValueError("This invocation identity is reserved for BPMN Signal deliveries")
    provided_input_names = set(input_data)
    if idempotency_key and idempotency_key.strip():
        # Reattach an admitted native operation even when its definition has
        # since been archived. This path never admits an additional effect.
        admitted = await get_db().scalar(select(ProcessRun).where(
            ProcessRun.launcher_agent_id == agent_id, ProcessRun.engine_code == "galaris",
            ProcessRun.idempotency_key == idempotency_key.strip(),
            ProcessRun.launch_snapshot["workflow_id"].astext == workflow_id))
        if admitted is not None:
            from .native_runs import require_run
            from app.agent import management_scope_for
            from core.user import get_user_record
            actor: Any = agent_id
            if requester_user_id is not None:
                user = await get_user_record(requester_user_id)
                if user is None or not user.is_active:
                    raise PermissionError("An active human launcher is required")
                actor = await management_scope_for(user, get_db())
                actor.require(agent_id)
            definition = await get_definition(admitted.process_id)
            if definition is None:
                raise LookupError("Admitted process definition not found")
            await require_run(admitted.id, actor)
            _check_retry_replay(admitted, _retry_checkpoint)
            _check_called_process_replay(admitted, _called_process, parent_run_id, caller_node_attempt_id, _call_input_set)
            _check_start_event_replay(admitted, start_event_id, start_message, message_retry_from, start_signal=start_signal,
                message_route=start_message_route,
                participant=bpmn_participant, parallel_replay=_parallel_start_replay, actor_assignments=actor_assignments)
            if wait_for_completion:
                await _ensure_process_wait(admitted, definition)
            return await _start_response(admitted, definition, deduplicated=True)
    allowed = await get_for_agent(agent_id, workflow_id, include_archived=inherited_call,
                                  definition_id=_scheduled_definition_id)
    human_scope = None
    if requester_user_id is not None:
        from app.agent import management_scope_for
        from core.user import get_user_record
        user = await get_user_record(requester_user_id)
        if user is None or not user.is_active:
            raise PermissionError("An active human launcher is required")
        human_scope = await management_scope_for(user, get_db())
        human_scope.require(agent_id)
        if allowed is None or allowed.code is not None:
            from .native_definitions import get
            allowed, _ = await get(workflow_id, human_scope)
            if allowed.archived and not inherited_call:
                raise PermissionError("This process is archived")
    if allowed is None:
        raise PermissionError(render_prompt(
            await tr("process.errors.workflow_not_allowed"),
            workflow_id=workflow_id,
        ))
    if task_id is not None and parent_run_id is None:
        # Causality is resolved from engine-owned attempts, never agent input.
        from app.task import task_service
        from .models import ProcessNodeAttempt, ProcessNodeRun
        task = await task_service.get_by_id(task_id)
        origin_query = (select(ProcessRun, ProcessNodeAttempt.id)
            .join(ProcessNodeRun, ProcessNodeRun.run_id == ProcessRun.id)
            .join(ProcessNodeAttempt, ProcessNodeAttempt.node_run_id == ProcessNodeRun.id)
            .where(ProcessNodeAttempt.task_id == task_id))
        if task is None or task.agent_id != agent_id:
            origin_query = origin_query.where(ProcessRun.launcher_agent_id == agent_id)
        origin = (await get_db().execute(origin_query.limit(1))).first()
        if origin is not None:
            parent, caller = origin
            parent_run_id = parent.id
            root_run_id = parent.root_run_id or parent.id
            caller_node_attempt_id = caller
    process = allowed
    if _called_process is not None and (process.id != _called_process.definition_id or process.code is None):
        raise ValueError("The callable BPMN process belongs to another definition")
    if (_call_interface is not None or _call_outputs is not None) and process.code is None:
        raise ValueError("A BPMN Call Activity data interface requires a native callable Process")
    if signal_delivery is not None and signal_delivery.target_process_id != process.id:
        raise ValueError("The Signal delivery is for a different process definition")
    if start_event_id is not None and process.code is None:
        raise ValueError("Start Event selection requires a native BPMN process")
    if bpmn_participant is not None and process.code is None:
        raise ValueError("Participant selection requires a native BPMN process")
    if not process.engine_process_id:
        raise ValueError(await tr("process.errors.engine_process_id_missing"))
    tool = await _process_tool(process.service_id)

    engine = registry.get(tool.code)
    if isinstance(engine, IntegratedProcessEngine):
        input_data = await engine.prepare_input(agent_id, workflow_id, input_data)
        # Only invocation identity deduplicates integrated operations, never their prompt.
        idempotency_key = (idempotency_key or "").strip() or uuid4().hex

    explicit_key = idempotency_key.strip() if idempotency_key else None
    if explicit_key:
        existing = (
            await get_db().execute(select(ProcessRun).where(
                ProcessRun.launcher_agent_id == agent_id,
                ProcessRun.process_id == process.id,
                ProcessRun.idempotency_key == explicit_key,
            ))
        ).scalar_one_or_none()
        if existing is not None:
            _check_retry_replay(existing, _retry_checkpoint)
            _check_called_process_replay(existing, _called_process, parent_run_id, caller_node_attempt_id, _call_input_set)
            _check_start_event_replay(existing, start_event_id, start_message, message_retry_from, start_signal=start_signal,
                message_route=start_message_route,
                participant=bpmn_participant, parallel_replay=_parallel_start_replay, actor_assignments=actor_assignments)
            if wait_for_completion:
                await _ensure_process_wait(existing, process)
            return await _start_response(existing, process, deduplicated=True)

    if parent_run_id is not None and caller_node_attempt_id is not None:
        await _check_call_ancestry(parent_run_id, process.id, direct_call=_call_outputs is not None)

    native_definition: dict[str, Any] | None = None
    typed_native = False
    selected_inputs: list[str] = []
    bpmn_input_set: int | None = None
    parallel_gateway: str | None = None
    replayed: dict[str, ProcessSignal] = {}
    replay_routes: dict[str, dict[str, Any]] = {}
    conversation_replay: list[ConversationStartReceipt] = []
    start_conversation = start_message_route.start_conversation if start_message_route is not None else None
    initial_keys: StoredCorrelation = {}
    parallel_receipts: list[ParallelStartReceipt] = []
    parallel_entry = None
    if process.code is not None:
        from .native_definitions import read
        from .bpmn import Workflow, compile_bpmn_with_execution_declaration
        from .bpmn_event_data import matches_payload
        from .native_actors import resolve_assignments
        if _called_process is None:
            native_definition = await read(process.engine_process_id, human_scope or agent_id, include_imports=True)
        else:
            if not inherited_call:
                from .bpmn_calls import current_called_process
                current = await read(process.engine_process_id, human_scope or agent_id, include_imports=True)
                _called_process = current_called_process(_called_process, current)
            called_graph, executable = compile_bpmn_with_execution_declaration(_called_process.xml, sources=_called_process.sources)
            native_definition = {"xml": _called_process.xml, "revision": _called_process.revision,
                "title": _called_process.title, "graph": called_graph.model_dump(mode="json"),
                "declared_executable": executable, **(_called_process.sources or {})}
        declared_executable = native_definition["declared_executable"]
        if declared_executable is False and start_signal is None:
            raise ValueError("This BPMN process is declared non-executable")
        if bpmn_participant is not None:
            from .bpmn_collaboration import require_launch_participant
            from .bpmn_imports import snapshot_sources

            require_launch_participant(native_definition["xml"], bpmn_participant, snapshot_sources(native_definition))
        native_graph = Workflow.model_validate(native_definition["graph"])
        if _retry_checkpoint is not None and native_definition["revision"] != _retry_checkpoint.revision:
            raise ValueError("The Process revision changed after checking the continuation")
        if _call_outputs is not None:
            if native_definition["archived"]:
                raise PermissionError("This process is archived")
            _call_outputs.validate_against(native_graph, declared_executable)
        callable_interface = native_graph.io_specification
        if (_call_interface is not None and (callable_interface is None or not _call_interface.matches(callable_interface))
                or inherited_call and _call_interface is None and callable_interface is not None):
            raise ValueError("The BPMN Call Activity I/O specification does not match its callable Process")
        if conversation_user_id is None and task_id is not None:
            from app.task.facade import goal_task_requester_user, task_origin_requester_user
            conversation_user_id = (await goal_task_requester_user(task_id, agent_id=agent_id)
                or await task_origin_requester_user(task_id, agent_id=agent_id))
        await resolve_assignments(native_graph, agent_id, human_scope or agent_id, actor_assignments,
            conversation_user_id=conversation_user_id)
        native_definition["graph"] = native_graph.model_dump(mode="json")
        entry = None
        if _parallel_start_replay is not None:
            if (_parallel_start_replay.process_id != process.id or start_event_id is None
                    or _parallel_start_replay.launch_snapshot["definition"]["revision"] != native_definition["revision"]):
                raise ValueError("Replaying a BPMN Parallel Multiple Start requires its original revision")
            entry = native_graph.node(start_event_id)
            parallel_receipts = validate_parallel_start(entry, [ParallelStartReceipt.model_validate(raw)
                for raw in _parallel_start_replay.launch_snapshot["parallel_start_receipts"]])
            initial_keys = _parallel_start_replay.launch_snapshot.get("parallel_start_correlation", {})
        elif start_signal is not None:
            assert start_signal.signal_ref is not None
            if declared_executable is not True:
                raise ValueError("A Signal Start requires an executable BPMN process")
            entry = native_graph.signal_start(start_event_id, start_signal.signal_ref)
            if not matches_payload(start_signal.payload, entry.start_payload_binding(start_signal)):
                raise ValueError(f"{entry.id}: missing or incompatible data for BPMN Signal admission")
        elif start_message is None:
            selected_inputs = native_graph.inputs_for_start(start_event_id)
        else:
            entry = native_graph.message_start(start_event_id, start_message.message_ref)
            if start_conversation is not None and entry.start_event not in {"message", "multiple"}:
                raise ValueError(f"{entry.id}: a start Conversation requires a root BPMN Message Start Event")
            if (branch := native_graph.instantiating_gateway_flow(entry)) is not None and native_graph.node(branch.source).parallel_event_gateway:
                if start_message.correlation is None and (start_message_route is None or not start_message_route.correlation_keys):
                    raise ValueError(f"{branch.source}: a parallel Event-Based Gateway requires Message correlation")
                parallel_gateway = branch.source
            if not matches_payload(start_message.payload, entry.start_payload_binding(start_message)):
                raise ValueError(f"{entry.id}: missing or incompatible data for BPMN Message admission")
        if entry is not None and entry.parallel_multiple:
            parallel_entry = entry
            if start_conversation is not None:
                raise ValueError(f"{entry.id}: joining a start Conversation and Parallel Multiple Start is unsupported")
        if message_retry_from is not None and start_conversation is None:
            from .wait_events import parallel_retry_signals

            if (message_retry_from.process_id != process.id or parallel_gateway is None or start_message is None
                    or message_retry_from.launch_snapshot.get("start_parallel_gateway") != parallel_gateway):
                raise ValueError("The saved BPMN revision does not contain the previous parallel start")
            replayed, replay_routes = await parallel_retry_signals(message_retry_from, native_graph, parallel_gateway, start_message)
        typed_native = native_graph.typed
        if typed_native:
            from .values import conversational_patch, initialize_variables, normalize_patch, validate_resource_constraints
            declarations = [variable for variable in native_graph.variables if variable.name in selected_inputs]
            if _call_outputs is not None:
                from .bpmn_calls import MissingCallInputs
                from .facade import validate_launch_input_fields
                input_data, _ = await validate_launch_input_fields(agent_id,
                    [variable.model_dump(mode="json") for variable in declarations],
                    {name: input_data[name] for name in selected_inputs if name in input_data}, typed_values=True)
                provided_input_names = set(input_data)
                missing = [variable for variable in declarations if variable.name not in input_data and variable.default is None]
                if missing:
                    raise MissingCallInputs(str(native_definition["title"]), missing)
            if external_input:
                input_data = conversational_patch(declarations, input_data, path="process.input", typed_values=typed_input)
            if (callable_interface is not None and callable_interface.has_variants
                    and start_signal is None and start_message is None
                    and _parallel_start_replay is None):
                supplied = normalize_patch(declarations, input_data, path="process.input")
                input_data = initialize_variables(native_graph.variables, supplied)
                available = {name for name, value in input_data.items() if value.get("value") is not None}
                bpmn_input_set = callable_interface.select_start_set(set(supplied),
                    available if _call_input_set is None else available.intersection(supplied), _call_input_set)
                included = set(callable_interface.input_sets[bpmn_input_set].refs)
                for port in callable_interface.inputs:
                    if port.id not in included or (_call_input_set is not None and port.name not in supplied):
                        input_data.pop(port.name, None)
            else:
                input_data = initialize_variables(native_graph.variables, input_data, inputs=selected_inputs)
            await validate_resource_constraints(native_graph.variables, input_data, agent_id=agent_id)
            if _retry_checkpoint is not None:
                await validate_resource_constraints(native_graph.variables, _retry_checkpoint.data, agent_id=agent_id)
    if start_message_route is not None:
        from .bpmn_imports import snapshot_sources
        from .bpmn import Workflow
        from .message_dispatch import replay_conversation_starts, start_message_keys

        if (native_definition is None or start_message is None or parallel_gateway != start_message_route.parallel_gateway):
            raise ValueError("The current BPMN revision does not contain the previous Message route")
        sources = snapshot_sources(native_definition)
        initial_keys = start_message_keys(native_definition["xml"], start_message_route, start_message, replayed, replay_routes, sources=sources)
        if start_conversation is not None and message_retry_from is not None:
            if message_retry_from.process_id != process.id:
                raise ValueError("The previous start Conversation belongs to a different BPMN definition")
            conversation_replay = await replay_conversation_starts(message_retry_from, Workflow.model_validate(native_definition["graph"]),
                native_definition["xml"], start_message_route, start_message, initial_keys, sources)
    if (parallel_gateway is not None or start_conversation is not None) and start_message is not None:
        from .message_dispatch import require_new_message_group

        await require_new_message_group(process.id, parallel_gateway, agent_id, requester_user_id,
            start_message, start_message_route, initial_keys, participant=bpmn_participant)
    if parallel_entry is not None and _parallel_start_replay is None:
        if message_dispatch is None and signal_delivery is None:
            raise ValueError(f"{parallel_entry.id}: Parallel Multiple Start requires an admitted trigger")
        assert native_definition is not None
        receipt = parallel_start_receipt(parallel_entry, message=start_message, signal=start_signal)
        group = await stage_parallel_start(process.id, native_definition["revision"], parallel_entry,
            agent_id, requester_user_id, bpmn_participant, receipt, initial_keys)
        db = get_db()
        if len(group.receipts) < len(parallel_entry.start_triggers):
            if message_dispatch is not None:
                message_dispatch.delivered_at = _utcnow()
            if signal_delivery is not None:
                signal_delivery.settled_at = _utcnow()
            await db.commit()
            return None
        parallel_receipts = validate_parallel_start(parallel_entry, [ParallelStartReceipt.model_validate(raw)
            for raw in group.receipts.values()])
        initial_keys = group.correlation
        explicit_key = f"bpmn-parallel-start:{group.id}"
        await db.delete(group)
        start_message = start_signal = None
        start_message_route = None
    if typed_input and not typed_native:
        from .values import unwrap, validate_values
        input_data = {key: unwrap(value) for key, value in validate_values(input_data).items()}
    run_id = uuid4()
    callback_token = secrets.token_urlsafe(42)[:64]
    resolved_files = await _resolve_files(
        agent_id, runtime, files, run_id=run_id, task_id=task_id, references_only=typed_native
    )
    serialized_files = [item.model_dump(mode="json") for item in resolved_files]
    fingerprint = _json_fingerprint(process.id, input_data, serialized_files, start_event_id,
        called_process=_called_process is not None, bpmn_input_set=bpmn_input_set, bpmn_participant=bpmn_participant)
    if not explicit_key:
        window = runtime_settings.PROCESS_IDEMPOTENCY_WINDOW_SECONDS
        if window:
            cutoff = _utcnow() - timedelta(seconds=window)
            existing = (
                await get_db().execute(
                    select(ProcessRun)
                    .where(
                        ProcessRun.launcher_agent_id == agent_id,
                        ProcessRun.process_id == process.id,
                        ProcessRun.content_fingerprint == fingerprint,
                        ProcessRun.created_at >= cutoff,
                    )
                    .order_by(ProcessRun.created_at.desc())
                    .limit(1)
                )
            ).scalar_one_or_none()
            if existing is not None:
                if wait_for_completion:
                    await _ensure_process_wait(existing, process)
                return await _start_response(existing, process, deduplicated=True)

    launch_snapshot: dict[str, Any] = {
        "version": 1,
        "workflow_id": process.engine_process_id,
        "process_label": process.label,
        "service_code": tool.code,
        "input": input_data,
        "files": serialized_files,
    }
    if task_tool_operation is not None:
        launch_snapshot["task_tool_operation"] = str(task_tool_operation)
    if _scheduled_definition_id is not None:
        launch_snapshot["calendar_trigger" if _calendar_trigger else "goal_cycle"] = True
        if _scheduled_by_agent:
            launch_snapshot["scheduled_by_agent"] = True
    if native_definition is not None:
        definition = native_definition
        launch_snapshot["definition"] = {key: definition[key] for key in ("xml", "graph", "revision")}
        if "imports" in definition:
            launch_snapshot["definition"].update(imports=definition["imports"], location=definition["location"])
        launch_snapshot["process_label"] = definition["title"]
        if _retry_checkpoint is not None:
            launch_snapshot["retry_checkpoint"] = _retry_checkpoint.model_dump(mode="json")
        if _called_process is not None:
            launch_snapshot["called_process"] = True
        if bpmn_input_set is not None:
            launch_snapshot["bpmn_input_set"] = bpmn_input_set
        from .run_participants import participant_agents
        launch_snapshot["participant_agents"] = participant_agents(launch_snapshot, agent_id)
        if actor_assignments:
            launch_snapshot["actor_assignments"] = actor_assignments.copy()
    elif actor_assignments:
        raise ValueError("Actor assignments require a native BPMN process")
    if start_event_id is not None:
        launch_snapshot["start_event_id"] = start_event_id
    if bpmn_participant is not None:
        launch_snapshot["bpmn_participant"] = bpmn_participant.model_dump(mode="json")
    if start_message is not None:
        launch_snapshot["start_message"] = start_message.model_dump(mode="json")
    if start_message_route is not None:
        launch_snapshot["start_message_route"] = start_message_route.model_dump(mode="json")
    if start_signal is not None:
        launch_snapshot["start_signal"] = start_signal.model_dump(mode="json")
    if parallel_receipts:
        launch_snapshot["parallel_start_receipts"] = [receipt.model_dump(mode="json", exclude_none=True)
            for receipt in parallel_receipts]
        launch_snapshot["parallel_start_correlation"] = initial_keys
        if _parallel_start_replay is not None:
            launch_snapshot["parallel_start_replay_source"] = str(_parallel_start_replay.id)
    if parallel_gateway is not None:
        launch_snapshot["start_parallel_gateway"] = parallel_gateway
    if message_retry_from is not None and start_conversation is not None:
        launch_snapshot["start_conversation_replay_source"] = str(message_retry_from.id)
        launch_snapshot["start_conversation_replay"] = [receipt.model_dump(mode="json") for receipt in conversation_replay]
    elif message_retry_from is not None:
        launch_snapshot["start_parallel_replay_source"] = str(message_retry_from.id)
        launch_snapshot["start_parallel_replay"] = {target: signal.model_dump(mode="json") for target, signal in replayed.items()}
        if replay_routes:
            launch_snapshot["start_parallel_routes"] = replay_routes
    from app.services.facade import register_deferred_dispatch
    authorization_permit = await register_deferred_dispatch(launch_snapshot)
    if authorization_permit is not None:
        launch_snapshot["authorization_permit"] = str(authorization_permit)
    if parent_run_id is not None and caller_node_attempt_id is not None:
        from .models import ProcessNodeAttempt, ProcessNodeRun
        parent = await _locked_run(parent_run_id)
        caller = await get_db().scalar(select(ProcessNodeRun).join(ProcessNodeAttempt).where(
            ProcessNodeAttempt.id == caller_node_attempt_id, ProcessNodeRun.run_id == parent_run_id)
            .execution_options(populate_existing=True))
        if (parent is None or caller is None or caller.stopping or parent.status in TERMINAL_STATUSES
                or parent.status == "cancelling" or parent.engine_metadata.get("native", {}).get("cancel_requested")):
            raise PermissionError("The calling activity has stopped")
        if _called_process is not None and (parent.process_id != process.id
                or parent.launch_snapshot.get("definition", {}).get("revision") != _called_process.revision):
            raise ValueError("The called process does not belong to the caller's BPMN revision")
    run = ProcessRun(
        id=run_id,
        process_id=process.id,
        launcher_agent_id=agent_id,
        requester_user_id=requester_user_id,
        parent_run_id=parent_run_id,
        root_run_id=root_run_id,
        caller_node_attempt_id=caller_node_attempt_id,
        task_id=task_id,
        launch_snapshot=launch_snapshot,
        engine_code=tool.code,
        correlation_id=f"proc-{uuid4().hex}",
        idempotency_key=explicit_key,
        content_fingerprint=fingerprint,
        callback_token=callback_token,
        status="queued",
        input=input_data,
        execution_state={"bpmn_correlation": initial_keys} if initial_keys else {},
    )
    job = ProcessStartJob(run_id=run.id)
    db = get_db()
    db.add_all([run, job])
    await _append_event(run, "run.created", payload={"workflow_id": process.engine_process_id,
        **({"start_event_id": start_event_id} if start_event_id is not None else {})})
    await _append_event(run, "engine.start.requested", payload={"service_code": tool.code})
    if _retry_checkpoint is not None:
        await _append_event(run, "run.resumed_from_failure", payload={"source_run": str(_retry_checkpoint.source_run), "node_key": _retry_checkpoint.node_key})
    if start_message is not None:
        await _append_event(run, "run.message.started", payload={"event": start_message.model_dump(mode="json")})
    if start_signal is not None:
        await _append_event(run, "run.signal.started", payload={"event": start_signal.model_dump(mode="json")})
    if parallel_receipts:
        await _append_event(run, "run.parallel_multiple.started",
            payload={"triggers": launch_snapshot["parallel_start_receipts"]})
    process_id = process.id
    try:
        if native_definition is not None:
            from .input_provenance import record_inputs
            await db.flush()
            selected = {name: value for name, value in input_data.items() if name in selected_inputs}
            origins = input_origins if input_origins is not None else {name: ({"kind": "human", "actor_user_id": requester_user_id}
                if requester_user_id is not None else {"kind": "agent"}) for name in selected if name in provided_input_names}
            await record_inputs(run, selected, origins=origins)
        if parallel_receipts and _parallel_start_replay is None:
            for kind, delivery in (("message", ProcessMessageDispatch), ("signal", ProcessSignalStartDelivery)):
                trigger_ids = [receipt.event.event_id for receipt in parallel_receipts
                    if receipt.kind == kind and receipt.event is not None]
                if trigger_ids:
                    await db.execute(update(delivery).where(delivery.id.in_(trigger_ids), delivery.target_run_id.is_(None))
                        .values(target_run_id=run.id))
        if message_dispatch is not None:
            message_dispatch.target_run_id = run.id
            message_dispatch.delivered_at = _utcnow()
        if signal_delivery is not None:
            signal_delivery.target_run_id = run.id
            signal_delivery.settled_at = _utcnow()
        if _scheduled_definition_id is not None:
            # The scheduler commits the job and its owning trigger together.
            await db.flush()
            return await _start_response(run, process, deduplicated=False)
        await db.commit()
    except IntegrityError:
        if _scheduled_definition_id is not None:
            raise
        await db.rollback()
        if not explicit_key:
            raise
        existing = (
            await db.execute(select(ProcessRun).where(
                ProcessRun.launcher_agent_id == agent_id,
                ProcessRun.process_id == process_id,
                ProcessRun.idempotency_key == explicit_key,
            ))
        ).scalar_one_or_none()
        if existing is None:
            raise
        _check_retry_replay(existing, _retry_checkpoint)
        _check_called_process_replay(existing, _called_process, parent_run_id, caller_node_attempt_id, _call_input_set)
        _check_start_event_replay(existing, start_event_id, start_message, message_retry_from, start_signal=start_signal,
            message_route=start_message_route,
            participant=bpmn_participant, parallel_replay=_parallel_start_replay, actor_assignments=actor_assignments)
        # Rollback expires loaded ORM objects even with expire_on_commit=False.
        # Reload explicitly before building the existing invocation's receipt.
        await db.refresh(process)
        return await _start_response(existing, process, deduplicated=True)
    await publish_run_created(run.id, process.engine_process_id, tool.code)
    if wait_for_completion:
        await _ensure_process_wait(run, process)
    return await _start_response(run, process, deduplicated=False)


async def publish_run_created(run_id: UUID, workflow_id: str, engine_code: str) -> None:
    metrics.increment("process_runs_started_total", process_code=workflow_id, engine=engine_code)
    await websocket.emit("process_run", "create", {"id": str(run_id), "status": "queued"}, None)


_StartParams = ParamSpec("_StartParams")


def _requires_started_run(admit: Callable[_StartParams, Awaitable[ProcessStartResponse | None]]
                          ) -> Callable[_StartParams, Awaitable[ProcessStartResponse]]:
    @wraps(admit)
    async def start(*args: _StartParams.args, **kwargs: _StartParams.kwargs) -> ProcessStartResponse:
        result = await admit(*args, **kwargs)
        if result is None:
            raise ValueError("This BPMN Start Event is waiting for its remaining triggers")
        return result
    return start


start_process = _requires_started_run(admit_process)


def _check_called_process_replay(run: ProcessRun, target: FrozenCall | None, parent_id: UUID | None,
                                 attempt_id: UUID | None, input_set: int | None) -> None:
    if input_set is not None and input_set != run.launch_snapshot.get("bpmn_input_set"):
        raise ValueError("This invocation already selected a different BPMN input set")
    if target is None:
        return
    from .bpmn_calls import called_process_identity
    from .bpmn_imports import snapshot_sources

    definition = run.launch_snapshot.get("definition", {})
    if (not run.launch_snapshot.get("called_process") or run.process_id != target.definition_id
            or run.parent_run_id != parent_id or run.caller_node_attempt_id != attempt_id):
        raise ValueError("This invocation already selected a different callable BPMN process")
    if parent_id is None:
        if called_process_identity(definition["xml"]) != called_process_identity(target.xml):
            raise ValueError("This invocation already selected a different callable BPMN process")
    elif (definition.get("xml") != target.xml or definition.get("revision") != target.revision
            or snapshot_sources(definition) != target.sources):
        raise ValueError("This invocation already selected a different callable BPMN process")


def _check_retry_replay(run: ProcessRun, checkpoint: RetryCheckpoint | None) -> None:
    if checkpoint is not None and run.launch_snapshot.get("retry_checkpoint") != checkpoint.model_dump(mode="json"):
        raise ValueError("This invocation already selected a different Process checkpoint")


async def _check_call_ancestry(parent_id: UUID, process_id: int, *, direct_call: bool) -> None:
    from sqlalchemy import literal
    from .bpmn_calls import MAX_CALL_DEPTH

    ancestry = select(ProcessRun.parent_run_id, ProcessRun.process_id, literal(1).label("depth")).where(
        ProcessRun.id == parent_id).cte(recursive=True)
    ancestry = ancestry.union_all(select(ProcessRun.parent_run_id, ProcessRun.process_id, ancestry.c.depth + 1)
        .join(ancestry, ProcessRun.id == ancestry.c.parent_run_id).where(ancestry.c.depth < MAX_CALL_DEPTH))
    ancestors = (await get_db().execute(select(ancestry.c.process_id, ancestry.c.depth))).tuples().all()
    if any(depth >= MAX_CALL_DEPTH for _, depth in ancestors):
        raise ValueError(f"Process call depth exceeds {MAX_CALL_DEPTH}")
    if direct_call and any(identity == process_id for identity, _ in ancestors):
        raise ValueError("Process call cycle: the called process is already an ancestor of this execution")


async def _locked_run(run_id: UUID) -> Optional[ProcessRun]:
    result = await get_db().execute(
        select(ProcessRun).where(ProcessRun.id == run_id).with_for_update()
        .execution_options(populate_existing=True)
    )
    return result.scalar_one_or_none()


def _engine_run_reference(run: ProcessRun) -> EngineRunReference:
    return EngineRunReference(
        id=run.id,
        engine_run_id=run.engine_run_id,
        correlation_id=run.correlation_id,
        callback_token=run.callback_token,
    )


async def get_run(run_id: UUID) -> Optional[ProcessRun]:
    return await get_db().get(ProcessRun, run_id)


async def delete_run(run_id: UUID) -> bool:
    run = await get_run(run_id)
    if run is None:
        return False
    if run.status not in TERMINAL_STATUSES:
        raise ValueError(await tr("process.errors.active_run_delete"))
    if run.parent_run_id is not None or await get_db().scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == run.id).limit(1)):
        raise ValueError("A run referenced by process ancestry must retain its durable history")
    db = get_db()
    if run.engine_code == "galaris":
        from core.storage import retire_file_references
        await retire_file_references(f"galaris://processes/runs/{run.id}/attachments/")
    await db.delete(run)
    await db.commit()
    await websocket.emit("process_run", "delete", {
        "id": str(run_id), "launcher_agent_id": run.launcher_agent_id,
    }, None)
    return True


async def list_runs(
    *,
    agent_id: int | None = None,
    workflow_id: str | None = None,
    status: str | None = None,
    limit: int = 100,
    participant_agent_id: int | None = None,
    administrative_agent_ids: Collection[int] | None = None,
) -> list[ProcessRunRead]:
    from .query_policy import prepare_process_read
    await prepare_process_read()
    query = select(ProcessRun.id).join(ProcessDefinition, ProcessDefinition.id == ProcessRun.process_id)
    if administrative_agent_ids is not None:
        query = query.where(ProcessRun.launcher_agent_id.in_(administrative_agent_ids))
    if agent_id is not None:
        query = query.where(ProcessRun.launcher_agent_id == agent_id)
    if participant_agent_id is not None:
        from .native_runs import readable_run_clause
        from .native_access import administrative_run_clause
        administrative = await administrative_run_clause(participant_agent_id)
        query = query.where(or_(
            and_(ProcessRun.engine_code == "galaris", readable_run_clause(participant_agent_id, administrative=administrative)),
            and_(ProcessRun.engine_code != "galaris", or_(administrative, ProcessRun.launcher_agent_id == participant_agent_id))))
    if workflow_id:
        query = query.where(ProcessDefinition.engine_process_id == workflow_id)
    if status:
        query = query.where(ProcessRun.status == status)
    query = query.order_by(ProcessRun.created_at.desc()).limit(max(1, min(limit, 500)))
    return await _run_reads(query)


async def paginate_runs(
    *,
    agent_id: int | None = None,
    process_id: int | None = None,
    workflow_id: str | None = None,
    status: str | None = None,
    active: bool | None = None,
    search: str | None = None,
    created_after: datetime | None = None,
    created_before: datetime | None = None,
    sort_by: str = "created_at",
    descending: bool = True,
    page: int = 1,
    page_size: int = 20,
    agent_ids: Collection[int] | None = None,
    native_actor: AgentManagementScope | None = None,
    summary_only: bool = False,
) -> tuple[list[ProcessRun], int]:
    """Select a page, optionally omitting private JSON for summary consumers."""
    if native_actor is not None:
        from .query_policy import prepare_process_read
        await prepare_process_read()
    base = select(ProcessRun.id).join(
        ProcessDefinition,
        ProcessDefinition.id == ProcessRun.process_id,
    )
    if agent_id is not None:
        base = base.where(ProcessRun.launcher_agent_id == agent_id)
    if agent_ids is not None:
        base = base.where(ProcessRun.launcher_agent_id.in_(agent_ids))
    if native_actor is not None:
        from .native_runs import readable_run_clause
        base = base.where(or_(ProcessRun.engine_code != "galaris", readable_run_clause(native_actor)))
    if process_id is not None:
        base = base.where(ProcessRun.process_id == process_id)
    if workflow_id:
        base = base.where(ProcessDefinition.engine_process_id == workflow_id)
    if status:
        base = base.where(ProcessRun.status == status)
    if active is not None:
        is_active = ProcessRun.status.not_in(TERMINAL_STATUSES)
        base = base.where(is_active if active else ~is_active)
    if created_after is not None:
        base = base.where(ProcessRun.created_at >= created_after)
    if created_before is not None:
        base = base.where(ProcessRun.created_at <= created_before)
    if search and search.strip():
        pattern = f"%{search.strip()}%"
        base = base.where(or_(
            sa_cast(ProcessRun.id, String).ilike(pattern),
            ProcessRun.status.ilike(pattern),
            ProcessRun.engine_run_id.ilike(pattern),
            ProcessDefinition.engine_process_id.ilike(pattern),
            ProcessDefinition.label.ilike(pattern),
        ))

    total = int((await get_db().execute(
        select(func.count()).select_from(base.subquery())
    )).scalar_one())
    sort_columns = {
        "status": ProcessRun.status,
        "launcher_agent_id": ProcessRun.launcher_agent_id,
        "created_at": ProcessRun.created_at,
        "finished_at": ProcessRun.finished_at,
    }
    sort_column = sort_columns.get(sort_by, ProcessRun.created_at)
    ordering = sort_column.desc() if descending else sort_column.asc()
    id_ordering = ProcessRun.id.desc() if descending else ProcessRun.id.asc()
    paged_ids = (
        base.order_by(ordering, id_ordering)
        .offset((page - 1) * page_size)
        .limit(page_size)
    )
    query = select(ProcessRun).where(ProcessRun.id.in_(paged_ids)).order_by(ordering, id_ordering)
    if summary_only:
        query = query.options(
            defer(ProcessRun.data, raiseload=True),
            defer(ProcessRun.execution_state, raiseload=True),
            defer(ProcessRun.raw_snapshot, raiseload=True),
            defer(ProcessRun.analysis, raiseload=True),
            defer(ProcessRun.launch_snapshot, raiseload=True),
        )
    rows = (await get_db().execute(query)).scalars().all()
    return list(rows), total


async def _run_read(run: ProcessRun, *, fresh: bool = True) -> ProcessRunRead:
    from app.agent import Agent

    # SQLAlchemy populates ``updated_at`` through ``onupdate`` and may expire it
    # after commit. Reloading explicitly prevents synchronous lazy loading in Pydantic.
    await get_db().refresh(run)
    process = await get_db().get(ProcessDefinition, run.process_id)
    if process is None:
        process = (
            await get_db().execute(
                select(ProcessDefinition)
                .where(ProcessDefinition.id == run.process_id)
                .execution_options(include_historized=True)
            )
        ).scalar_one_or_none()
    agent = await get_db().get(Agent, run.launcher_agent_id)
    base = ProcessRunRead.model_validate(run)
    return base.model_copy(update={
        "workflow_id": process.engine_process_id if process else str(run.launch_snapshot.get("workflow_id") or ""),
        "process_label": process.label if process else str(run.launch_snapshot.get("process_label") or ""),
        "launcher_agent_code": agent.code if agent else None,
        "fresh": fresh,
        "summary": await tr(f"process.summary.{run.status}"),
    })


async def _run_reads(run_ids: Sequence[UUID] | Select[tuple[UUID]]) -> list[ProcessRunRead]:
    """Serialize already selected runs without loading their private execution state."""
    from app.agent import Agent

    fields = set(ProcessRunRead.model_fields) | {"engine_code"}
    columns = [column for column in ProcessRun.__table__.columns if column.key in fields]
    summaries: dict[UUID, ProcessRunRead] = {}
    if isinstance(run_ids, Select):
        selections: list[Sequence[UUID] | Select[tuple[UUID]]] = [run_ids]
    else:
        selections = [run_ids[offset:offset + 500] for offset in range(0, len(run_ids), 500)]
    for selection in selections:
        query = (select(
                *columns,
                ProcessDefinition.engine_process_id.label("workflow_id"),
                ProcessDefinition.label.label("process_label"),
                Agent.code.label("launcher_agent_code"),
                ProcessRun.launch_snapshot["workflow_id"].label("snapshot_workflow_id"),
                ProcessRun.launch_snapshot["process_label"].label("snapshot_process_label"),
            )
            .select_from(ProcessRun)
            .outerjoin(ProcessDefinition, ProcessDefinition.id == ProcessRun.process_id)
            .outerjoin(Agent, and_(Agent.id == ProcessRun.launcher_agent_id, Agent.deleted_at.is_(None)))
            .where(ProcessRun.id.in_(selection)))
        if isinstance(run_ids, Select):
            # Read summaries and their live authorization in one SQL snapshot.
            # Keep normal soft-deletion filtering throughout the scoped query.
            query = query.order_by(ProcessRun.created_at.desc())
        else:
            query = query.execution_options(include_historized=True)
        rows = (await get_db().execute(query)).mappings().all()
        for row in rows:
            base = ProcessRunRead.model_validate(row)
            summaries[base.id] = base.model_copy(update={
                "workflow_id": base.workflow_id if base.workflow_id is not None else str(row["snapshot_workflow_id"] or ""),
                "process_label": base.process_label if base.process_label is not None else str(row["snapshot_process_label"] or ""),
                "summary": await tr(f"process.summary.{base.status}"),
            })
    if isinstance(run_ids, Select):
        return list(summaries.values())
    if any(run_id not in summaries for run_id in run_ids):
        raise InvalidRequestError("A selected process run no longer exists")
    return [summaries[run_id] for run_id in run_ids]


async def get_run_detail(run_id: UUID, *, refresh_if_stale: bool = False) -> Optional[ProcessRunDetail]:
    """Read persisted state. The legacy flag requests a freshness indication."""
    run = await get_run(run_id)
    if run is None:
        return None
    event_rows = (
        await get_db().execute(
            select(ProcessRunEvent)
            .where(ProcessRunEvent.run_id == run.id,
                true() if run.engine_code != "galaris" else ProcessRunEvent.event_type != "run.inputs.provenance")
            .order_by(ProcessRunEvent.created_at)
        )
    ).scalars().all()
    from app.llm.models import LLMCall

    llm_rows = (
        await get_db().execute(
            select(LLMCall)
            .where(LLMCall.process_run_id == run.id)
            .order_by(LLMCall.started_at)
        )
    ).scalars().all()
    task_ids = {
        task_id
        for task_id in [run.task_id, run.await_task_id, *(call.task_id for call in llm_rows)]
        if task_id is not None
    }
    base = await _run_read(run)
    if base.status not in TERMINAL_STATUSES:
        fresh = not bool((base.engine_metadata or {}).get("last_refresh_error"))
        if refresh_if_stale:
            last = base.updated_at or base.created_at
            fresh = fresh and (_utcnow() - last).total_seconds() < runtime_settings.PROCESS_REFRESH_STALENESS_SECONDS
        base = base.model_copy(update={"fresh": fresh})
    return ProcessRunDetail(**base.model_dump(), events=[
        ProcessRunEventRead.model_validate(event) for event in event_rows
    ], task_ids=sorted(task_ids, key=str), llm_calls=[
        ProcessLLMCallRead.model_validate(call) for call in llm_rows
    ])


async def list_for_task_ids(
    task_ids: Sequence[UUID],
    *,
    limit: int = 100,
) -> list[ProcessRunDetail]:
    """Return process evidence linked to any task in an analysis graph."""

    normalized_task_ids = tuple(dict.fromkeys(task_ids))
    if not normalized_task_ids:
        return []
    rows = list(
        (
            await get_db().scalars(
                ProcessRun.histo_filter(
                    select(ProcessRun)
                    .where(
                        or_(
                            ProcessRun.task_id.in_(normalized_task_ids),
                            ProcessRun.await_task_id.in_(normalized_task_ids),
                        )
                    )
                    .order_by(ProcessRun.created_at.asc(), ProcessRun.id.asc())
                    .limit(max(1, min(limit, 500)))
                )
            )
        ).all()
    )
    details: list[ProcessRunDetail] = []
    for row in rows:
        detail = await get_run_detail(row.id)
        if detail is not None:
            details.append(detail)
    return details


async def list_run_summaries_for_scope(
    run_ids: Sequence[UUID],
    task_ids: Sequence[UUID],
    *,
    limit: int = 500,
) -> list[ProcessRunRead]:
    """Return bounded run summaries linked directly or through scoped Tasks."""

    normalized_run_ids = tuple(dict.fromkeys(run_ids))
    normalized_task_ids = tuple(dict.fromkeys(task_ids))
    if normalized_run_ids and normalized_task_ids:
        scope_condition = or_(
            ProcessRun.id.in_(normalized_run_ids),
            ProcessRun.task_id.in_(normalized_task_ids),
            ProcessRun.await_task_id.in_(normalized_task_ids),
        )
    elif normalized_run_ids:
        scope_condition = ProcessRun.id.in_(normalized_run_ids)
    elif normalized_task_ids:
        scope_condition = or_(
            ProcessRun.task_id.in_(normalized_task_ids),
            ProcessRun.await_task_id.in_(normalized_task_ids),
        )
    else:
        return []
    rows = list(
        (
            await get_db().scalars(
                ProcessRun.histo_filter(
                    select(ProcessRun.id)
                    .where(scope_condition)
                    .order_by(ProcessRun.created_at, ProcessRun.id)
                    .limit(max(1, min(limit, 500)))
                )
            )
        ).all()
    )
    return await _run_reads(rows)


async def list_run_summaries_page_for_scope(
    run_ids: Sequence[UUID],
    task_ids: Sequence[UUID],
    *,
    page: int = 1,
    page_size: int = 50,
) -> tuple[list[ProcessRunRead], int]:
    """Return one recent-first page of runs linked directly or through scoped Tasks."""

    normalized_run_ids = tuple(dict.fromkeys(run_ids))
    normalized_task_ids = tuple(dict.fromkeys(task_ids))
    if normalized_run_ids and normalized_task_ids:
        scope_condition = or_(
            ProcessRun.id.in_(normalized_run_ids),
            ProcessRun.task_id.in_(normalized_task_ids),
            ProcessRun.await_task_id.in_(normalized_task_ids),
        )
    elif normalized_run_ids:
        scope_condition = ProcessRun.id.in_(normalized_run_ids)
    elif normalized_task_ids:
        scope_condition = or_(
            ProcessRun.task_id.in_(normalized_task_ids),
            ProcessRun.await_task_id.in_(normalized_task_ids),
        )
    else:
        return [], 0
    total = int(
        await get_db().scalar(
            select(func.count(ProcessRun.id)).where(
                scope_condition,
                ProcessRun.deleted_at.is_(None),
            )
        )
        or 0
    )
    rows = list(
        (
            await get_db().scalars(
                ProcessRun.histo_filter(
                    select(ProcessRun.id)
                    .where(scope_condition)
                    .order_by(ProcessRun.created_at.desc(), ProcessRun.id.desc())
                    .offset((page - 1) * page_size)
                    .limit(page_size)
                )
            )
        ).all()
    )
    return await _run_reads(rows), total


async def _apply_snapshot(run: ProcessRun, snapshot: EngineRunSnapshot, event_type: str) -> None:
    from .input_preparation import waiting_for_inputs
    if waiting_for_inputs(run):
        await _append_event(run, "engine.snapshot.ignored", payload={"reason": "process_inputs", "event_type": event_type})
        return
    if not await _transition(
        run, snapshot.status, event_type=event_type, payload=snapshot.model_dump(mode="json")
    ):
        return
    run.engine_run_id = snapshot.engine_run_id or run.engine_run_id
    if snapshot.output is not None:
        # Exact business JSON is owned by the internal run. Diagnostic
        # sanitization remains mandatory for external callbacks and telemetry.
        run.output = snapshot.output if run.engine_code == "galaris" else cast(dict[str, Any], await _sanitize(snapshot.output))
    run.raw_snapshot = cast(Optional[dict[str, Any]], await _sanitize(snapshot.raw))
    run.engine_metadata = {
        **(run.engine_metadata or {}),
        "last_observed_at": _utcnow().isoformat(),
        "refresh_failures": 0,
        "last_refresh_error": None,
        "next_refresh_at": run.engine_metadata.get("native", {}).get("wait_refresh_at")
            if run.engine_code == "galaris" and run.status == "running" else None,
        "observation_degraded": False,
    }
    if run.error_code == "observation_unavailable":
        run.error_code = None
        run.error_message = None
    if snapshot.error:
        run.error_code = snapshot.error.code
        run.error_message = str(await _sanitize(snapshot.error.message))
        if snapshot.error.node_name:
            run.engine_metadata = {
                **(run.engine_metadata or {}),
                "failed_node": snapshot.error.node_name,
            }


async def _reconcile_authorization_receipt(run: ProcessRun) -> None:
    if run.status in TERMINAL_STATUSES and (permit := run.launch_snapshot.get("authorization_permit")):
        from app.services.facade import finish_action
        await finish_action(UUID(str(permit)), deferred=True,
            outcome="completed" if run.status == "success" else "failed",
            receipt={"process_run": str(run.id), "status": run.status, "remote_run": run.engine_run_id})


apply_engine_snapshot = _apply_snapshot


async def refresh_run(run_id: UUID, *, confirm_terminal_stop: bool = False) -> ProcessRun:
    run = await get_run(run_id)
    if run is None:
        raise LookupError(await tr("process.errors.run_not_found"))
    from .input_preparation import waiting_for_inputs
    if waiting_for_inputs(run):
        return run
    uncertain_terminal = (run.status in TERMINAL_STATUSES and confirm_terminal_stop
        and (run.engine_metadata or {}).get("remote_may_continue") is True)
    if run.status in TERMINAL_STATUSES and not uncertain_terminal:
        await _resolve_await_if_terminal(run)
        return run
    reference = _engine_run_reference(run)
    if uncertain_terminal and not reference.engine_run_id:
        return run
    # The start job owns admission. An engine without a submitted identity
    # can only report "unknown", which would otherwise consume that job.
    if run.status == "queued" and reference.engine_run_id is None:
        return run
    engine = registry.get(run.engine_code)
    try:
        if isinstance(engine, IntegratedProcessEngine):
            permit = run.launch_snapshot.get("authorization_permit")
            async with continued_deferred_dispatch(UUID(str(permit)) if permit else None,
                agent_id=run.launcher_agent_id,
                payload={key: value for key, value in run.launch_snapshot.items() if key != "authorization_permit"}):
                snapshot = await asyncio.wait_for(engine.get_run(_engine_run_reference(run)),
                    timeout=engine.refresh_timeout_seconds)
        else:
            snapshot = await asyncio.wait_for(engine.get_run(_engine_run_reference(run)),
                timeout=runtime_settings.PROCESS_REFRESH_TIMEOUT_SECONDS)
    except AuthorizationSuspended:
        return run
    except AuthorizationClosed as error:
        locked = await _locked_run(run.id)
        if locked is not None and locked.status not in TERMINAL_STATUSES:
            locked.error_code = "authorization_invalidated"
            locked.error_message = "The authorization for further process effects is unavailable."
            await _transition(locked, "error", event_type="authorization.invalidated")
            await get_db().commit()
            await _resolve_await_if_terminal(locked)
        raise ProcessEngineError("authorization_invalidated", "Process authorization was revoked") from error
    except asyncio.TimeoutError as error:
        exc = ProcessEngineError(
            "engine_timeout",
            "Process engine refresh timed out.",
            retryable=True,
        )
        await _record_refresh_failure(run.id, exc)
        raise exc from error
    except ProcessEngineError as exc:
        await _record_refresh_failure(run.id, exc)
        raise
    except Exception as error:
        if not get_db().is_active:
            await get_db().rollback()
        exc = ProcessEngineError("engine_unreachable", str(error), retryable=True)
        await _record_refresh_failure(run_id, exc)
        raise exc from error
    locked = await _locked_run(run.id)
    if locked is None:
        raise LookupError(await tr("process.errors.run_not_found"))
    if uncertain_terminal:
        # A read can establish physical termination without rewriting the logical
        # cancellation or its immutable output. Match the exact run we polled.
        if (snapshot.status in TERMINAL_STATUSES and _engine_run_reference(locked) == reference
                and snapshot.engine_run_id in {None, reference.engine_run_id}):
            locked.engine_metadata = {**(locked.engine_metadata or {}), "remote_may_continue": False,
                "replacement_stop_evidence": {"status": snapshot.status, "observed_at": _utcnow().isoformat()}}
            await _append_event(locked, "engine.replacement_stop.confirmed", payload={"status": snapshot.status})
            await get_db().commit()
        return locked
    await _apply_snapshot(locked, snapshot, "engine.refresh")
    await get_db().commit()
    await _reconcile_authorization_receipt(locked)
    await _resolve_await_if_terminal(locked)
    await websocket.emit("process_run", "update", {"id": str(locked.id), "status": locked.status}, None)
    return locked


async def refresh_active_runs(*, engine_code: str | None = None, parallel: bool = False, batch_size: int = 100) -> int:
    """Refresh active remote runs when no callback is available."""
    # A terminal state is durable before task fan-in. Reconcile that boundary
    # after a crash, independently of callbacks and of the remote engine.
    pending_ids = list((await get_db().scalars(
        select(ProcessRun.id).where(
            ProcessRun.status.in_(TERMINAL_STATUSES),
            ProcessRun.await_task_id.is_not(None),
            ProcessRun.await_resolved_at.is_(None),
        ).order_by(ProcessRun.finished_at, ProcessRun.id).limit(100)
    )).all())
    for run_id in pending_ids:
        try:
            run = await get_db().get(ProcessRun, run_id)
            if run is not None:
                await _resolve_await_if_terminal(run)
        except Exception:
            await get_db().rollback()
            logger.warning("Process await reconciliation failed for {}", run_id)
    cutoff = _utcnow() - timedelta(seconds=runtime_settings.PROCESS_REFRESH_STALENESS_SECONDS)
    run_ids = list(
        (
            await get_db().execute(
                select(ProcessRun.id)
                .where(
                    ProcessRun.status.in_({"running", "waiting", "unknown", "cancelling"}),
                    ProcessRun.engine_code == engine_code if engine_code is not None else true(),
                    ProcessRun.engine_run_id.is_not(None),
                    or_(
                        func.coalesce(
                            func.pg_input_is_valid(ProcessRun.engine_metadata["next_refresh_at"].astext, "timestamp with time zone"),
                            False,
                        ).is_(False),
                        case(
                            (func.pg_input_is_valid(ProcessRun.engine_metadata["next_refresh_at"].astext, "timestamp with time zone"),
                             sa_cast(ProcessRun.engine_metadata["next_refresh_at"].astext, DateTime(timezone=True))),
                            else_=None,
                        ) <= _utcnow(),
                    ),
                    or_(
                        (ProcessRun.engine_code == "galaris") & (ProcessRun.updated_at <= _utcnow() - timedelta(seconds=1)),
                        ProcessRun.updated_at <= cutoff,
                        (
                            ProcessRun.updated_at.is_(None)
                            & (ProcessRun.created_at <= cutoff)
                        ),
                    ),
                )
                .order_by(func.coalesce(ProcessRun.updated_at, ProcessRun.created_at), ProcessRun.id)
                .limit(max(1, min(batch_size, 100)))
            )
        ).scalars().all()
    )
    refreshed = 0
    if parallel:
        await get_db().commit()
        from .workers import refresh_runs
        return await refresh_runs(run_ids)

    for run_id in run_ids:
        try:
            await refresh_run(run_id)
            refreshed += 1
        except Exception as exc:
            logger.warning("Automatic process refresh failed for {}: {}", run_id, exc)
    return refreshed


async def _record_refresh_failure(run_id: UUID, exc: ProcessEngineError) -> None:
    run = await _locked_run(run_id)
    if run is None or run.status in TERMINAL_STATUSES:
        return
    metadata = dict(run.engine_metadata or {})
    try:
        failures = max(0, int(metadata.get("refresh_failures") or 0)) + 1
    except (ValueError, TypeError):
        # This is optional observation bookkeeping, never execution evidence.
        failures = 1
    delay = min(3600, max(1, runtime_settings.PROCESS_REFRESH_STALENESS_SECONDS) * 2 ** min(failures - 1, 10))
    metadata.update({
        "refresh_failures": failures,
        "last_refresh_error": str(await _sanitize(exc.message)),
        "last_refresh_error_code": exc.code,
        "last_refresh_failed_at": _utcnow().isoformat(),
        "next_refresh_at": (_utcnow() + timedelta(seconds=delay)).isoformat(),
        "observation_degraded": failures >= runtime_settings.PROCESS_REFRESH_MAX_FAILURES or not exc.retryable,
    })
    run.engine_metadata = metadata
    await _append_event(
        run,
        "engine.refresh.failed",
        payload={"code": exc.code, "attempt": failures, "retryable": exc.retryable},
    )
    if metadata["observation_degraded"]:
        run.error_code = "observation_unavailable"
        run.error_message = str(await _sanitize(exc.message))
        if run.status in {"running", "waiting"}:
            await _transition(
                run, "unknown", event_type="engine.observation.degraded",
                payload={"code": exc.code, "refresh_failures": failures},
            )
    metrics.increment("process_refresh_failures_total", engine=run.engine_code, error_code=exc.code)
    await get_db().commit()
    await websocket.emit("process_run", "update", {"id": str(run.id), "status": run.status}, None)
    logger.warning(
        "Process refresh failed for {} ({}/{}): {}",
        run.id,
        failures,
        runtime_settings.PROCESS_REFRESH_MAX_FAILURES,
        exc.message,
    )


async def _resolve_await_if_terminal(run: ProcessRun) -> None:
    if run.status not in TERMINAL_STATUSES or run.await_task_id is None or run.await_resolved_at is not None:
        return
    from app.task import collab

    await collab.resolve_process_await(
        await_task_id=run.await_task_id,
        process_label=str(
            run.launch_snapshot.get("process_label")
            or run.launch_snapshot.get("workflow_id")
        ),
        run_id=run.id,
        status=run.status,
        output=run.output,
        error=run.error_message,
    )
    run.await_resolved_at = _utcnow()
    await get_db().commit()


async def receive_callback(
    run_id: UUID, token: str, event: ProcessCallbackEvent
) -> tuple[ProcessRun, bool]:
    run = await _locked_run(run_id)
    if run is None:
        raise LookupError(await tr("process.errors.run_not_found"))
    if not secrets.compare_digest(token or "", run.callback_token):
        metrics.increment("process_callback_auth_failures_total", engine=run.engine_code)
        raise PermissionError(await tr("process.errors.invalid_callback_token"))
    if run.engine_code == "galaris":
        raise PermissionError("Internal runs accept only fenced engine transitions")
    duplicate = (
        await get_db().execute(select(ProcessRunEvent.id).where(
            ProcessRunEvent.run_id == run.id,
            ProcessRunEvent.event_id == event.event_id,
        ))
    ).scalar_one_or_none()
    if duplicate is not None:
        metrics.increment("process_callback_duplicates_total", engine=run.engine_code)
        await _resolve_await_if_terminal(run)
        return run, True
    event_payload = event.model_dump(mode="json")
    await _append_event(
        run,
        event.event_type or "engine.callback.received",
        source=run.engine_code,
        event_id=event.event_id,
        payload=event_payload,
    )
    accepted = await _transition(
        run, event.status, event_type="run.completed" if event.status in TERMINAL_STATUSES else "run.progress",
        source=run.engine_code, payload=event_payload,
    )
    if accepted:
        run.engine_run_id = event.engine_run_id or run.engine_run_id
        if event.output is not None:
            run.output = cast(dict[str, Any], await _sanitize(event.output))
        if event.error is not None:
            run.error_code = event.error.code
            run.error_message = str(await _sanitize(event.error.message))
    await get_db().commit()
    if accepted:
        await _reconcile_authorization_receipt(run)
    metrics.increment(
        "process_callbacks_total",
        engine=run.engine_code,
        status=event.status,
    )
    if event.occurred_at is not None:
        occurred_at = event.occurred_at
        if occurred_at.tzinfo is None:
            occurred_at = occurred_at.replace(tzinfo=timezone.utc)
        metrics.observe(
            "process_callback_delivery_seconds",
            max(0.0, (_utcnow() - occurred_at).total_seconds()),
            engine=run.engine_code,
        )
    await _resolve_await_if_terminal(run)
    await websocket.emit("process_run", "update", {"id": str(run.id), "status": run.status}, None)
    return run, False


async def cancel_run(run_id: UUID) -> ProcessRun:
    run = await _locked_run(run_id)
    if run is None:
        raise LookupError(await tr("process.errors.run_not_found"))
    if run.status in TERMINAL_STATUSES:
        await _resolve_await_if_terminal(run)
        return run
    from .input_preparation import waiting_for_inputs
    if waiting_for_inputs(run):
        await _transition(run, "cancelled", event_type="run.inputs.cancelled")
        await get_db().commit()
        await _resolve_await_if_terminal(run)
        return run
    metrics.increment("process_cancel_requests_total", engine=run.engine_code)
    if run.status == "queued":
        job = (
            await get_db().execute(
                select(ProcessStartJob).where(ProcessStartJob.run_id == run.id).with_for_update(skip_locked=True)
            )
        ).scalar_one_or_none()
        if job is not None and job.status == "pending" and job.locked_at is None:
            job.status = "cancelled"
            await _transition(run, "cancelled", event_type="run.cancelled", payload={"remote_may_continue": False})
            await get_db().commit()
            await _resolve_await_if_terminal(run)
            return run
    engine = registry.get(run.engine_code)
    if not engine.supports_cancel:
        if isinstance(engine, IntegratedProcessEngine):
            raise ProcessEngineError("cancel_unsupported", "The media provider cannot confirm cancellation; tracking continues.")
        run.engine_metadata = {**(run.engine_metadata or {}), "remote_may_continue": True}
        await _transition(run, "cancelled", event_type="run.cancelled", payload={"remote_may_continue": True})
        await get_db().commit()
        await _resolve_await_if_terminal(run)
        return run
    await _transition(run, "cancelling", event_type="engine.cancel.requested")
    if run.engine_code == "galaris" and run.engine_metadata.get("native", {}).get("wait_refresh_at"):
        run.engine_metadata = {**run.engine_metadata, "next_refresh_at": None}
    await get_db().commit()
    try:
        snapshot = await engine.cancel_run(_engine_run_reference(run))
    except ProcessEngineError as exc:
        if exc.code != "cancel_unsupported":
            raise
        locked = await _locked_run(run.id)
        if locked is None:
            raise LookupError(await tr("process.errors.run_not_found"))
        locked.engine_metadata = {**(locked.engine_metadata or {}), "remote_may_continue": True}
        await _transition(locked, "cancelled", event_type="run.cancelled", payload={"remote_may_continue": True})
        await get_db().commit()
        await _resolve_await_if_terminal(locked)
        return locked
    locked = await _locked_run(run.id)
    if locked is None:
        raise LookupError(await tr("process.errors.run_not_found"))
    await _apply_snapshot(locked, snapshot, "engine.cancel.confirmed")
    locked.engine_metadata = {**(locked.engine_metadata or {}), "remote_may_continue": False}
    await get_db().commit()
    await _resolve_await_if_terminal(locked)
    return locked


def _check_start_event_replay(run: ProcessRun, identity: str | None, start_message: ProcessSignal | None = None,
                              message_retry_from: ProcessRun | None = None, *, start_signal: ProcessSignal | None = None,
                              message_route: MessageRoute | None = None, participant: ParticipantReference | None = None,
                              parallel_replay: ProcessRun | None = None, actor_assignments: dict[str, int] | None = None) -> None:
    if actor_assignments and actor_assignments != run.launch_snapshot.get("actor_assignments"):
        raise ValueError("This invocation already selected different actor assignments")
    if identity is not None and identity != run.launch_snapshot.get("start_event_id"):
        raise ValueError("This invocation already selected a different Start Event")
    if (participant.model_dump(mode="json") if participant is not None else None) != run.launch_snapshot.get("bpmn_participant"):
        raise ValueError("This invocation already selected a different BPMN participant")
    if (start_message.model_dump(mode="json") if start_message is not None else None) != run.launch_snapshot.get("start_message"):
        raise ValueError("This invocation already selected a different start trigger")
    if (message_route.model_dump(mode="json") if message_route is not None else None) != run.launch_snapshot.get("start_message_route"):
        raise ValueError("This invocation already selected a different Message route")
    if (start_signal.model_dump(mode="json") if start_signal is not None else None) != run.launch_snapshot.get("start_signal"):
        raise ValueError("This invocation already selected a different start trigger")
    replay_source = run.launch_snapshot.get("start_conversation_replay_source") or run.launch_snapshot.get("start_parallel_replay_source")
    if (str(message_retry_from.id) if message_retry_from is not None else None) != replay_source:
        raise ValueError("This invocation already selected a different run to replay")
    if (str(parallel_replay.id) if parallel_replay is not None else None) != run.launch_snapshot.get("parallel_start_replay_source"):
        raise ValueError("This invocation already selected a different Parallel Multiple Start to replay")


def retry_input(run: ProcessRun) -> dict[str, Any]:
    """Re-submit process inputs without turning internal defaults into caller inputs."""
    graph = run.launch_snapshot.get("definition", {}).get("graph", {})
    if any(run.launch_snapshot.get(key) is not None for key in
           ("start_message", "start_signal", "parallel_start_receipts")):
        return {}
    if graph.get("schema_version") == "galaris.bpmn/v2":
        from .bpmn import Workflow
        inputs = Workflow.model_validate(graph).inputs_for_start(run.launch_snapshot.get("start_event_id"))
        return {name: run.input[name] for name in inputs if name in run.input}
    return run.input


async def admitted_retry_checkpoint(run: ProcessRun, idempotency_key: str) -> RetryCheckpoint | None:
    snapshot = await get_db().scalar(select(ProcessRun.launch_snapshot).where(
        ProcessRun.launcher_agent_id == run.launcher_agent_id, ProcessRun.engine_code == "galaris",
        ProcessRun.idempotency_key == idempotency_key,
        ProcessRun.launch_snapshot["workflow_id"].astext == run.launch_snapshot["workflow_id"],
    ))
    if snapshot is None:
        return None
    checkpoint = RetryCheckpoint.model_validate(snapshot.get("retry_checkpoint"))
    if checkpoint.source_run != run.id:
        raise ValueError("This invocation already selected a different Process checkpoint")
    return checkpoint


async def launch_retry(run: ProcessRun, *, agent_id: int, workflow_id: str, requester_user_id: int | None = None,
                       task_id: UUID | None = None, idempotency_key: str | None = None, runtime: str = "internal",
                       checkpoint: RetryCheckpoint | None = None) -> ProcessStartResponse:
    from .bpmn_calls import retry_called_process
    from .native_actors import frozen_conversation_user
    from .bpmn_collaboration import MessageRoute, ParticipantReference

    if run.status not in TERMINAL_STATUSES:
        raise ValueError("Only a terminal run can be retried")
    if run.launch_snapshot.get("compensation_source") is not None:
        raise ValueError("A BPMN compensation is launched by its calling process")
    raw_message = run.launch_snapshot.get("start_message")
    raw_signal = run.launch_snapshot.get("start_signal")
    parallel_replay = run if run.launch_snapshot.get("parallel_start_receipts") is not None else None
    raw_message_route = run.launch_snapshot.get("start_message_route")
    message_route = MessageRoute.model_validate(raw_message_route) if raw_message_route is not None else None
    participant = run.launch_snapshot.get("bpmn_participant")
    called = retry_called_process(run)
    if any(item is not None for item in (raw_message, raw_signal, parallel_replay, called)) and not idempotency_key:
        idempotency_key = f"retry:{run.id}:{uuid4().hex}"
    return await start_process(
        agent_id=agent_id, workflow_id=workflow_id, input_data=retry_input(run),
        start_event_id=run.launch_snapshot.get("start_event_id"),
        actor_assignments=run.launch_snapshot.get("actor_assignments"),
        conversation_user_id=frozen_conversation_user(run),
        bpmn_participant=ParticipantReference.model_validate(participant) if participant is not None else None,
        start_message=ProcessSignal.model_validate(raw_message) if raw_message is not None else None,
        start_message_route=message_route,
        start_signal=ProcessSignal.model_validate(raw_signal) if raw_signal is not None else None,
        message_retry_from=run if run.launch_snapshot.get("start_parallel_gateway") is not None
            or message_route is not None and message_route.start_conversation is not None else None,
        requester_user_id=requester_user_id, task_id=task_id, idempotency_key=idempotency_key, runtime=runtime,
        _called_process=called, _call_input_set=run.launch_snapshot.get("bpmn_input_set") if called is not None else None,
        _parallel_start_replay=parallel_replay,
        _retry_checkpoint=checkpoint,
        files=[ProcessFileInput(uri=str(item.get("uri") or item.get("path") or ""),
            slot=item.get("slot"), description=str(item.get("description") or ""))
            for item in run.launch_snapshot.get("files", []) if item.get("uri") or item.get("path")],
    )


async def retry_run(run_id: UUID) -> ProcessStartResponse:
    run = await get_run(run_id)
    if run is None:
        raise LookupError(await tr("process.errors.run_not_found"))
    if run.status not in {"error", "cancelled"}:
        raise ValueError(await tr("process.errors.retry_terminal_only"))
    process = await get_db().get(ProcessDefinition, run.process_id)
    if process is None:
        process = (
            await get_db().execute(
                select(ProcessDefinition)
                .where(ProcessDefinition.id == run.process_id)
                .execution_options(include_historized=True)
            )
        ).scalar_one_or_none()
    if process is None:
        raise LookupError(await tr("process.errors.definition_not_found"))
    raw_files = cast(list[dict[str, Any]], run.launch_snapshot.get("files") or [])
    runtime = str(raw_files[0].get("runtime") or "internal") if raw_files else "internal"
    response = await launch_retry(run,
        agent_id=run.launcher_agent_id,
        workflow_id=process.engine_process_id,
        requester_user_id=run.requester_user_id if any(run.launch_snapshot.get(key) is not None
            for key in ("start_message", "start_signal", "called_process")) else None,
        idempotency_key=f"retry:{run.id}:{uuid4().hex}",
        task_id=run.task_id,
        runtime=runtime,
    )
    await _append_event(run, "run.retried", payload={"new_run_id": str(response.run_id)})
    await get_db().commit()
    metrics.increment("process_retry_requests_total", engine=run.engine_code)
    return response


async def analyze_run(run_id: UUID) -> ProcessAnalysis:
    detail = await get_run_detail(run_id)
    if detail is None:
        raise LookupError(await tr("process.errors.run_not_found"))
    run = await get_run(run_id)
    if run is None:
        raise LookupError(await tr("process.errors.run_not_found"))
    duration: float | None = None
    if run.started_at:
        duration = max(0.0, ((run.finished_at or _utcnow()) - run.started_at).total_seconds())
    failed_steps: list[str] = []
    for event in detail.events:
        raw_error = event.payload.get("error")
        nested_error = cast(dict[str, Any], raw_error) if isinstance(raw_error, dict) else {}
        node_name = event.payload.get("node_name") or nested_error.get("node_name")
        if node_name and (
            event.payload.get("status") == "error"
            or nested_error
            or event.event_type.endswith("failed")
        ):
            failed_steps.append(str(node_name))
    failed_steps = sorted(set(failed_steps))
    agent_calls = [event.payload for event in detail.events if event.event_type == "agent.called"]
    llm_calls: list[dict[str, Any]] = []
    try:
        from app.llm.models import LLMCall

        rows = (
            await get_db().execute(
                select(LLMCall).where(LLMCall.process_run_id == run.id).order_by(LLMCall.started_at)
            )
        ).scalars().all()
        llm_calls = [{
            "id": str(call.id), "model": call.requested_model, "status": call.status,
            "duration": call.duration, "error": call.error,
        } for call in rows]
    except (AttributeError, ImportError):
        pass
    recommendations: list[str] = []
    if run.status == "error":
        recommendations.append(await tr("process.recommendation_retry"))
        if run.error_code in {"engine_unreachable", "unauthorized", "not_found"}:
            recommendations.append(await tr("process.recommendation_engine"))
    analysis = ProcessAnalysis(
        run_id=run.id,
        success=run.status == "success",
        status=cast(Any, run.status),
        summary=await tr(f"process.summary.{run.status}"),
        duration_seconds=duration,
        failed_steps=failed_steps,
        agent_calls=agent_calls,
        llm_calls=llm_calls,
        recommendations=recommendations,
    )
    run.analysis = analysis.model_dump(mode="json")
    await get_db().commit()
    return analysis


async def record_inbound_call(
    run_id: UUID,
    *,
    kind: str,
    target_code: str,
    metadata: dict[str, Any] | None = None,
    agent_ids: Collection[int] | None = None,
) -> None:
    run = await _locked_run(run_id)
    if run is None or (
        agent_ids is not None and run.launcher_agent_id not in agent_ids
    ):
        raise LookupError(await tr("process.errors.correlation_not_found"))
    if kind == "agent":
        from app.agent import Agent

        process = await get_db().get(ProcessDefinition, run.process_id)
        assigned_agent = (
            await get_db().get(Agent, process.agent_id)
            if process is not None and process.agent_id is not None
            else None
        )
        if assigned_agent is None or assigned_agent.code != target_code:
            raise PermissionError(await tr("process.errors.correlated_process_denied"))
    await _append_event(
        run,
        f"{kind}.called",
        source=kind,
        payload={"target_code": target_code, **(metadata or {})},
    )
    await get_db().commit()
    metrics.increment("process_inbound_calls_total", kind=kind, target=target_code)


async def sync_tool_definitions(service_code: str) -> list[dict[str, Any]]:
    definitions = await registry.get(service_code).sync_definitions()
    return [definition.model_dump(mode="json") for definition in definitions]


async def process_start_jobs(*, batch_size: int = 10, engine_code: str | None = None, job_id: int | None = None) -> int:
    processed = 0
    for _ in range(max(1, batch_size)):
        db = get_db()
        now = _utcnow()
        lock_timeout = max(
            [runtime_settings.PROCESS_START_TIMEOUT_SECONDS] + [
                engine.start_timeout_seconds for code in (registry.codes() if engine_code is None else (engine_code,))
                if isinstance(engine := registry.get(code), IntegratedProcessEngine)
            ]
        )
        stale_lock = now - timedelta(seconds=max(30.0, lock_timeout * 2))
        job = (
            await db.execute(
                select(ProcessStartJob)
                .join(ProcessRun, ProcessRun.id == ProcessStartJob.run_id)
                .where(
                    ProcessStartJob.status == "pending",
                    ProcessStartJob.available_at <= now,
                    ProcessRun.engine_code == engine_code if engine_code is not None else true(),
                    ProcessStartJob.id == job_id if job_id is not None else true(),
                    or_(ProcessStartJob.locked_at.is_(None), ProcessStartJob.locked_at < stale_lock),
                )
                .order_by(ProcessStartJob.available_at, ProcessStartJob.id)
                .with_for_update(of=ProcessStartJob, skip_locked=True)
                .limit(1)
            )
        ).scalar_one_or_none()
        if job is None:
            break
        job.attempts += 1
        job.locked_at = now
        metrics.observe(
            "process_start_job_lag_seconds",
            max(0.0, (now - job.created_at).total_seconds()),
        )
        attempt = job.attempts
        run = await db.get(ProcessRun, job.run_id)
        if run is None or run.status != "queued":
            job.status = "cancelled" if run and run.status == "cancelled" else "done"
            await db.commit()
            processed += 1
            continue
        process = (
            await db.execute(
                select(ProcessDefinition)
                .where(ProcessDefinition.id == run.process_id)
                .execution_options(include_historized=True)
            )
        ).scalar_one()
        await db.commit()
        started = asyncio.get_running_loop().time()
        authorization_permit = run.launch_snapshot.get("authorization_permit")
        calendar_trigger = run.launch_snapshot.get("calendar_trigger") is True
        scheduled = calendar_trigger or run.launch_snapshot.get("goal_cycle") is True
        dispatch_claimed = False
        from app.services.facade import claim_deferred_dispatch, finish_action, authorized_request
        try:
            try:
                snapshot = LaunchSnapshot.model_validate(run.launch_snapshot)
            except ValidationError as error:
                # Invalid/future launch data must never invoke an external effect,
                # nor poison all subsequent jobs in this engine's queue.
                raise ProcessEngineError(
                    "invalid_launch_snapshot", "Unsupported or invalid durable launch snapshot",
                ) from error
            if scheduled:
                allowed = await db.scalar(
                    select(ProcessDefinition.id).join(ServiceModel, ServiceModel.id == ProcessDefinition.service_id)
                    .where(
                        ProcessDefinition.id == run.process_id,
                        ProcessDefinition.engine_process_id == snapshot.workflow_id,
                        ProcessDefinition.deleted_at.is_(None),
                        ProcessDefinition.archived.is_(False),
                        ServiceModel.code == run.engine_code,
                        agent_definition_access(run.launcher_agent_id),
                    )
                )
                if allowed is None:
                    code = "calendar_process_unavailable" if calendar_trigger else "goal_process_unavailable"
                    raise ProcessEngineError(code, "The scheduled process is no longer available to its agent")
                if calendar_trigger and run.launch_snapshot.get("scheduled_by_agent") is True:
                    from app.services.facade import has_active_native_function
                    if not await has_active_native_function(run.launcher_agent_id, "process_start"):
                        raise ProcessEngineError("calendar_process_unavailable", "Automatic process launch is no longer authorized")
                await db.commit()
            payload = ProcessStartPayload(
                input=snapshot.input, files=snapshot.files,
                launch_snapshot=snapshot.model_dump(mode="json"),
            )
            engine = registry.get(run.engine_code)
            if authorization_permit:
                if process.deleted_at is not None or process.engine_process_id != snapshot.workflow_id:
                    raise ProcessEngineError("authorization_invalidated", "Process changed after authorization")
                try:
                    await claim_deferred_dispatch(UUID(str(authorization_permit)), agent_id=run.launcher_agent_id,
                        payload={key: value for key, value in run.launch_snapshot.items() if key != "authorization_permit"})
                    dispatch_claimed = True
                except (PermissionError, ValueError) as error:
                    raise ProcessEngineError("authorization_invalidated", "Deferred authorization is unavailable") from error
            with authorized_request(UUID(str(authorization_permit)) if authorization_permit else None):
                result = await asyncio.wait_for(
                    engine.start_run(
                        snapshot.workflow_id if scheduled else process.engine_process_id or "",
                        _engine_run_reference(run), payload,
                    ),
                    timeout=(engine.start_timeout_seconds if isinstance(engine, IntegratedProcessEngine)
                             else runtime_settings.PROCESS_START_TIMEOUT_SECONDS),
                )
            if not result.accepted:
                raise ProcessEngineError(
                    "engine_rejected",
                    await tr("process.errors.engine_rejected"),
                )
            if authorization_permit:
                await finish_action(UUID(str(authorization_permit)), receipt=result.model_dump(mode="json"), deferred=True)
        except (BufferedAdmissionDeferred, AuthorizationSuspended):
            if dispatch_claimed and authorization_permit:
                from app.services.facade import release_buffered_dispatch
                await release_buffered_dispatch(UUID(str(authorization_permit)))
            locked_job = (await db.execute(
                select(ProcessStartJob).where(ProcessStartJob.id == job.id)
                .with_for_update().execution_options(populate_existing=True)
            )).scalar_one()
            locked_job.attempts = max(0, locked_job.attempts - 1)
            locked_job.locked_at = None
            locked_job.available_at = _utcnow() + timedelta(seconds=runtime_settings.PROCESS_START_RETRY_BACKOFF_SECONDS)
            await db.commit()
            processed += 1
            continue
        except asyncio.TimeoutError:
            exc = ProcessEngineError(
                "engine_timeout",
                await tr("process.errors.engine_timeout"),
                retryable=run.engine_code != "galaris",
            )
            metrics.increment("process_start_timeouts_total", engine=run.engine_code)
        except ProcessEngineError as error:
            exc = error
        except Exception as error:
            exc = ProcessEngineError("engine_unreachable", str(error), retryable=True)
        else:
            locked_job = (
                await db.execute(select(ProcessStartJob).where(ProcessStartJob.id == job.id).with_for_update())
            ).scalar_one()
            locked_run = await _locked_run(run.id)
            if locked_run is None:
                locked_job.status = "failed"
                await db.commit()
                continue
            if locked_run.status not in TERMINAL_STATUSES:
                locked_run.engine_run_id = result.engine_run_id or locked_run.engine_run_id
                locked_run.raw_snapshot = cast(dict[str, Any], await _sanitize(result.raw))
            locked_job.status = "done"
            locked_job.locked_at = None
            if locked_run.status == "queued":
                await _transition(
                    locked_run, "running", event_type="engine.start.accepted",
                    payload={"engine_run_id": result.engine_run_id},
                )
            else:
                await _append_event(
                    locked_run, "engine.start.accepted", payload={
                        "engine_run_id": result.engine_run_id,
                        "status_preserved": locked_run.status,
                    },
                )
            metrics.observe(
                "process_start_latency_seconds",
                asyncio.get_running_loop().time() - started,
                engine=locked_run.engine_code,
            )
            await db.commit()
            await websocket.emit("process_run", "update", {"id": str(locked_run.id), "status": locked_run.status}, None)
            processed += 1
            continue

        max_retries = runtime_settings.PROCESS_START_MAX_RETRIES
        if dispatch_claimed and authorization_permit:
            await finish_action(UUID(str(authorization_permit)), outcome="outcome_unknown", deferred=True)
            # A lost response after admission is not proof that the remote effect did not start.
            exc = ProcessEngineError("authorization_outcome_unknown", "The admitted process outcome must be reconciled")
        locked_job = (
            await db.execute(select(ProcessStartJob).where(ProcessStartJob.id == job.id).with_for_update())
        ).scalar_one()
        locked_run = await _locked_run(run.id)
        if locked_run is None:
            locked_job.status = "failed"
            await db.commit()
            continue
        if locked_run.status in TERMINAL_STATUSES:
            # A callback can finish the run before the start response arrives.
            # Its durable outcome outranks a lost or rejected HTTP response.
            locked_job.status = "done"
            locked_job.locked_at = None
            await _append_event(locked_run, "engine.start.failed", payload={
                "code": exc.code, "status_preserved": locked_run.status,
            })
            await db.commit()
            await _resolve_await_if_terminal(locked_run)
            processed += 1
            continue
        if exc.retryable and attempt < max_retries and locked_run.status == "queued":
            base = runtime_settings.PROCESS_START_RETRY_BACKOFF_SECONDS
            delay = min(base * (2 ** max(0, attempt - 1)), 3600.0)
            locked_job.available_at = _utcnow() + timedelta(seconds=delay)
            locked_job.locked_at = None
            await _append_event(locked_run, "engine.start.retry", payload={
                "attempt": attempt, "delay_seconds": delay, "code": exc.code,
            })
            metrics.increment("process_start_retries_total", process_code=process.engine_process_id)
        else:
            locked_job.status = "failed"
            locked_job.locked_at = None
            locked_run.error_code = "engine_unreachable" if exc.retryable else exc.code
            locked_run.error_message = str(await _sanitize(exc.message))
            await _transition(locked_run, "unknown" if exc.code == "authorization_outcome_unknown" else "error",
                event_type="run.outcome_unknown" if exc.code == "authorization_outcome_unknown" else "run.failed",
                payload={"code": exc.code})
            metrics.increment(
                "process_runs_failed_total", process_code=process.engine_process_id,
                engine=locked_run.engine_code, error_code=locked_run.error_code or "unknown",
            )
        await db.commit()
        # A terminal start failure must wake the synthetic child created for a
        # caller awaiting this process.  Callback and refresh transitions already
        # do this; start-job exhaustion is another terminal path and must obey the
        # same fan-in contract.
        await _resolve_await_if_terminal(locked_run)
        processed += 1
    return processed


async def purge_retention(*, preview: bool = False, batch_size: int = 100) -> dict[str, int]:
    from .retention import purge_retention as purge

    return await purge(preview=preview, batch_size=batch_size)


async def file_reference(run_id: UUID, file_id: str, token: str) -> ProcessFileRef:
    run = await get_run(run_id)
    if run is None:
        raise LookupError(await tr("process.errors.run_not_found"))
    if not secrets.compare_digest(token or "", run.callback_token):
        raise PermissionError(await tr("process.errors.invalid_file_token"))
    snapshot = LaunchSnapshot.model_validate(run.launch_snapshot)
    for ref in snapshot.files:
        if ref.id == file_id:
            if ref.expires_at < _utcnow():
                raise PermissionError(await tr("process.errors.file_reference_expired"))
            return ref
    raise PermissionError(await tr("process.errors.file_wrong_run"))
