from core.util import require_editorial_client
from fastapi import Depends, Request
from datetime import date

from fastapi import APIRouter, HTTPException, Query, status
from typing import Any, List, cast
from uuid import UUID

from core.authorize import authorize
from core.authorize import Privileges
from core.i18n import render_prompt, tr
from core.database import get_db
from app.agent import AgentManagementScope, current_management_scope

from .schemas import (
    Work as WorkSchema,
    WorkCreate,
    WorkCommand,
    WorkUpdate,
    WorkFull,
    WorkPage,
    WorkBudget, WorkChildSummary,
)
from . import work_service
from .models import NATIVE_TEXT_LEASE_OWNER
from .activity_snapshot import WorkActivityQuery, WorkActivitySnapshot, activity_snapshots, readable_activity_work_items
from .call_recovery import WorkCallRecoveryCommand, WorkCallRecoveryState, request_recovery
from .cost_report import WorkCostReport, cost_report

from loguru import logger

router = APIRouter(prefix="/work", tags=["work_items"])


async def _detail(key: str) -> str:
    return await tr(f"work_api.errors.{key}")


async def _work_scope_or_404(work_id: UUID) -> tuple[Any, AgentManagementScope]:
    scope = await current_management_scope()
    work = await work_service.get_by_id(work_id)
    if work is None or not scope.allows(work.agent_id):
        raise HTTPException(status_code=404, detail=await _detail("not_found"))
    return work, scope


async def _require_agent_scope(
    scope: AgentManagementScope,
    agent_id: int | None,
) -> int:
    if not scope.allows(agent_id):
        raise HTTPException(status_code=404, detail=await _detail("not_found"))
    assert agent_id is not None
    return agent_id


# Work CRUD

@router.get("", response_model=List[WorkSchema])
@authorize(privileges=[Privileges.WORK_ACCESS, Privileges.WORK_EDIT])
async def read_work_items(
    skip: int = Query(default=0, ge=0),
    limit: int = Query(default=50, ge=1, le=500),
    agent_id: int | None = None,
    goal_id: UUID | None = None,
):
    """List all work items."""
    scope = await current_management_scope()
    work_items = await work_service.get_all(
        skip=skip,
        limit=limit,
        agent_id=agent_id,
        goal_id=goal_id,
        agent_ids=scope.agent_ids,
    )
    return work_items


@router.get("/recent", response_model=WorkPage)
@authorize(privileges=[Privileges.WORK_ACCESS, Privileges.WORK_EDIT])
async def read_recent_work_items(
    skip: int = Query(default=0, ge=0),
    limit: int = Query(default=50, ge=1, le=500),
    agent_id: int | None = None,
    goal_id: UUID | None = None,
    topic_id: UUID | None = None,
    q: str | None = None,
    errors_only: bool = False,
    paused_only: bool = False,
    active: bool | None = None,
    date_from: date | None = None,
    date_to: date | None = None,
):
    """List work_items from newest to oldest by creation date across all statuses."""
    scope = await current_management_scope()
    work_items = await work_service.get_recent(
        skip=skip,
        limit=limit,
        agent_id=agent_id,
        goal_id=goal_id,
        topic_id=topic_id,
        search=q,
        errors_only=errors_only,
        paused_only=paused_only,
        active=active,
        date_from=date_from,
        date_to=date_to,
        agent_ids=scope.agent_ids,
    )
    page_total, summary = await work_service.summarize_recent(
        agent_id=agent_id,
        goal_id=goal_id,
        topic_id=topic_id,
        search=q,
        date_from=date_from,
        date_to=date_to,
        agent_ids=scope.agent_ids,
        errors_only=errors_only,
        paused_only=paused_only,
        active=active,
    )
    return WorkPage(
        items=[WorkSchema.model_validate(t) for t in work_items],
        total=page_total,
        summary=summary,
    )


@router.get("/active", response_model=List[WorkSchema])
@authorize(privileges=[Privileges.WORK_ACCESS, Privileges.WORK_EDIT])
async def read_active_work_items(
    limit: int = Query(default=10, ge=1, le=50),
) -> List[WorkSchema]:
    """List work_items that are currently being processed."""
    scope = await current_management_scope()
    work_items = await work_service.get_active(limit=limit, agent_ids=scope.agent_ids)
    return [WorkSchema.model_validate(work) for work in work_items]


@router.get("/active-agents", response_model=list[int])
@authorize(privileges=[Privileges.WORK_ACCESS, Privileges.WORK_EDIT])
async def read_active_agents() -> list[int]:
    scope = await current_management_scope()
    return await work_service.active_agent_ids(scope.agent_ids)


@router.post("/activity")
@authorize(privileges=[Privileges.WORK_ACCESS, Privileges.WORK_EDIT])
async def read_work_activity(query: WorkActivityQuery) -> list[WorkActivitySnapshot]:
    scope = await current_management_scope()
    return await activity_snapshots(await readable_activity_work_items(query.work_ids, scope.agent_ids))


@router.get("/{work_id}", response_model=WorkSchema)
@authorize(privileges=[Privileges.WORK_ACCESS, Privileges.WORK_EDIT])
async def read_work(
    work_id: UUID,
):
    """Get a work item and its assignments by ID."""
    work, _ = await _work_scope_or_404(work_id)
    return work


@router.post("/{work_id}/recover-call", response_model=WorkCallRecoveryState)
@authorize(privileges=Privileges.WORK_EDIT)
async def recover_work_call(work_id: UUID, command: WorkCallRecoveryCommand) -> WorkCallRecoveryState:
    await _work_scope_or_404(work_id)
    try:
        return await request_recovery(work_id, command)
    except work_service.WorkConflictError as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc


@router.get("/{work_id}/budget", response_model=WorkBudget)
@authorize(privileges=[Privileges.WORK_ACCESS, Privileges.WORK_EDIT])
async def read_work_budget(work_id: UUID) -> WorkBudget:
    """Inspect optional admission limits within the same work authorization scope."""
    from .budget import inspect_budget

    work, _ = await _work_scope_or_404(work_id)
    return await inspect_budget(get_db(), work)


@router.get("/{work_id}/costs", response_model=WorkCostReport)
@authorize(privileges=[Privileges.WORK_ACCESS, Privileges.WORK_EDIT])
async def read_work_costs(work_id: UUID) -> WorkCostReport:
    work, scope = await _work_scope_or_404(work_id)
    return await cost_report(work.id, scope.agent_ids)


@router.post("", dependencies=[Depends(require_editorial_client)], response_model=WorkSchema, status_code=status.HTTP_201_CREATED)
@authorize(privileges=Privileges.WORK_EDIT)
async def create_work(
    work: WorkCreate,
    request: Request,
):
    """Create a work item."""
    scope = await current_management_scope()
    await _require_agent_scope(scope, work.agent_id)
    if work.requester_agent_id is not None:
        await _require_agent_scope(scope, work.requester_agent_id)
    for linked_id in (work.parent_id, work.source_work_id):
        if linked_id is not None:
            await _work_scope_or_404(linked_id)
    if work.goal_id is not None:
        from app.goal import goal_service

        goal = await goal_service.get_detail(work.goal_id)
        if goal is None or not scope.allows(goal.agent_id):
            raise HTTPException(status_code=404, detail=await _detail("not_found"))
    try:
        if work.project_task_uri is None:
            new_work = await work_service.create(work)
        else:
            new_work = await work_service.create(work, requester_user_id=scope.user_id,
                                                 authorization=request.headers.get("authorization"))
    except PermissionError as exc:
        raise HTTPException(status_code=404, detail=await _detail("not_found")) from exc
    except work_service.WorkConflictError as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc
    logger.debug(f"Work created: {new_work.label}")
    return new_work


@router.put("/{work_id}", dependencies=[Depends(require_editorial_client)], response_model=WorkSchema)
@authorize(privileges=Privileges.WORK_EDIT)
async def update_work(
    work_id: UUID,
    work_update: WorkUpdate,
):
    """Update an existing work item."""
    try:
        _, scope = await _work_scope_or_404(work_id)
        if "agent_id" in work_update.model_fields_set:
            await _require_agent_scope(scope, work_update.agent_id)
        work = await work_service.update(work_id, work_update)
    except work_service.WorkConflictError as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc
    if work is None:
        raise HTTPException(status_code=404, detail=await _detail("not_found"))
    logger.debug(f"Work updated: {work.label}")
    return work


@router.post("/{work_id}/retry", response_model=WorkSchema)
@authorize(privileges=Privileges.WORK_EDIT)
async def retry_work(work_id: UUID, command: WorkCommand):
    """Explicitly retry a failed work from its execution checkpoint."""
    from app.work.runner import go_next

    await _work_scope_or_404(work_id)

    try:
        work = await work_service.retry(work_id, command.expected_revision)
    except (work_service.WorkConflictError, ValueError) as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc
    if work is None:
        raise HTTPException(status_code=404, detail=await _detail("not_found"))
    raw_recovery = (
        work.data.get("delivery_recovery") if isinstance(work.data, dict) else None
    )
    recovery = (
        cast(dict[str, Any], raw_recovery)
        if isinstance(raw_recovery, dict)
        else None
    )
    if recovery is not None and recovery.get("status") == "running":
        try:
            recovery_child_id = UUID(str(recovery.get("child_work_id") or ""))
        except ValueError:
            recovery_child_id = None
        if recovery_child_id is not None:
            go_next(recovery_child_id, fast=True)
    go_next(work.id, fast=True)
    logger.info("Work retry requested: {}", work.id)
    return work


@router.post("/{work_id}/cancel", response_model=WorkSchema)
@authorize(privileges=Privileges.WORK_EDIT)
async def cancel_work(work_id: UUID, command: WorkCommand):
    """Explicitly cancel an active work and its in-flight action."""
    scope = await current_management_scope()
    try:
        work = await work_service.cancel(work_id, command.expected_revision, scope=scope)
    except (work_service.WorkConflictError, ValueError) as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc
    if work is None:
        raise HTTPException(status_code=404, detail=await _detail("not_found"))
    logger.info("Work cancelled: {}", work.id)
    return work


@router.post("/{work_id}/force-terminate", response_model=WorkSchema)
@authorize(privileges=Privileges.WORK_EDIT)
async def force_terminate_work(work_id: UUID, command: WorkCommand):
    """Force a durable terminal state and close directly attached workflows."""
    await _work_scope_or_404(work_id)
    try:
        work = await work_service.force_terminate(
            work_id, command.expected_revision
        )
    except (work_service.WorkConflictError, ValueError) as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc
    if work is None:
        raise HTTPException(status_code=404, detail=await _detail("not_found"))
    logger.warning("Work force-terminated: {}", work.id)
    return work


@router.delete("/cleanup", status_code=status.HTTP_204_NO_CONTENT)
@authorize(privileges=Privileges.WORK_PURGE)
async def cleanup_work_items():
    """Permanently delete processed work_items only."""
    scope = await current_management_scope()
    await work_service.cleanup_all(agent_ids=scope.agent_ids)
    logger.warning("Processed work_items cleaned up")
    return None


@router.delete("/{work_id}", status_code=status.HTTP_204_NO_CONTENT)
@authorize(privileges=Privileges.WORK_EDIT)
async def delete_work(
    work_id: UUID,
):
    """Stop and soft-delete a work item, including an active work."""
    await _work_scope_or_404(work_id)
    try:
        deleted = await work_service.delete(work_id)
    except work_service.WorkConflictError as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc
    if not deleted:
        raise HTTPException(status_code=404, detail=await _detail("not_found"))
    logger.debug(f"Work deleted: {work_id}")
    return None


@router.post("/{work_id}/restore", response_model=WorkSchema)
@authorize(privileges=Privileges.WORK_EDIT)
async def restore_work(
    work_id: UUID,
):
    """Restore a soft-deleted work."""
    scope = await current_management_scope()
    work = await work_service.restore(work_id, agent_ids=scope.agent_ids)
    if work is None:
        raise HTTPException(status_code=404, detail=await _detail("not_found"))
    logger.debug(f"Work restored: {work.label}")
    return work


@router.post("/{work_id}/pause", response_model=WorkSchema)
@authorize(privileges=Privileges.WORK_EDIT)
async def pause_work(
    work_id: UUID,
):
    """Pause a work item and its unfinished descendants."""
    await _work_scope_or_404(work_id)
    try:
        work = await work_service.pause_tree(work_id)
    except work_service.WorkConflictError as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc
    if work is None:
        raise HTTPException(status_code=404, detail=await _detail("not_found"))
    logger.info(f"Work paused: {work.label}")
    return work


@router.post("/{work_id}/resume", response_model=WorkSchema)
@authorize(privileges=Privileges.WORK_EDIT)
async def resume_work(
    work_id: UUID,
):
    """Resume a work item and its unfinished descendants."""
    from app.work.runner import go_next

    await _work_scope_or_404(work_id)
    try:
        work = await work_service.resume_tree(work_id)
    except work_service.WorkConflictError as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc
    if work is None:
        raise HTTPException(status_code=404, detail=await _detail("not_found"))
    go_next(work_id, fast=True)
    logger.info(f"Work resumed: {work.label}")
    return work


# Complete work views

@router.get("/{work_id}/full", response_model=WorkFull)
@authorize(privileges=[Privileges.WORK_ACCESS, Privileges.WORK_EDIT])
async def read_work_full(
    work_id: UUID,
):
    """Get a complete work with flat relationships."""
    work, _ = await _work_scope_or_404(work_id)
    return work


@router.get("/{work_id}/children", response_model=List[WorkSchema] | List[WorkChildSummary])
@authorize(privileges=[Privileges.WORK_ACCESS, Privileges.WORK_EDIT])
async def read_work_children(
    work_id: UUID,
    summary: bool = False,
):
    """List a work's children in creation order."""
    if summary:
        scope = await current_management_scope()
        children = await work_service.get_child_summaries(work_id, scope.agent_ids)
        if children is None:
            raise HTTPException(status_code=404, detail=await _detail("not_found"))
        return children
    _, scope = await _work_scope_or_404(work_id)
    return [
        work
        for work in await work_service.get_children(work_id)
        if scope.allows(work.agent_id)
    ]


# Work execution

@router.post("/{work_id}/run", response_model=WorkSchema)
@authorize(privileges=Privileges.WORK_EDIT)
async def run_work(
    work_id: UUID,
):
    """Start or continue processing a non-terminal work."""
    from app.work.models import WorkStatus
    from app.work.runner import go_next

    work, _ = await _work_scope_or_404(work_id)
    if work.lease_owner == NATIVE_TEXT_LEASE_OWNER:
        raise HTTPException(status_code=409, detail=await _detail("action_running"))
    if work.status in (WorkStatus.SUCCESS, WorkStatus.ERROR):
        raise HTTPException(
            status_code=400,
            detail=render_prompt(
                await _detail("cannot_restart"),
                status=work.status.value,
            ),
        )
    if work_service.is_held_by_user(work):
        raise HTTPException(
            status_code=400,
            detail=await _detail("paused"),
        )
    await work_service.preempt_running_agent_work_items(work.agent_id, exclude_work_id=work.id)
    # A manual RUN clears internal suspension (waiting for a peer, plan step, or clarification).
    # ``status`` already identifies the resume point, so only automatic pause reasons are cleared.
    if work.paused:
        work_service.clear_pauses(work)
        work = await work_service.save(work)
    go_next(work_id, fast=True)
    logger.info(f"Work run triggered: {work.label} (status={work.status.value})")
    return WorkSchema.model_validate(work)
