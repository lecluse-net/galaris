"""Durable Goal worker: judge terminal cycles, then materialize due WorkItems."""

from __future__ import annotations

import os
import socket
import hashlib
import json
from datetime import datetime, timedelta, timezone
from html import escape
from uuid import UUID, uuid4

from loguru import logger
from sqlalchemy import and_, exists, func, or_, select
from sqlalchemy.sql.elements import ColumnElement
from sqlalchemy.orm import selectinload

from app.agent.models import Agent
from app.llm import BudgetUnavailable, LLM, LLMCallPurpose, automatic_budget_blocked, budget_blocked
from app.llm.models import LLMCall
from app.process import ProcessEngineError
from app.process.facade import (
    active_scheduled_runs,
    publish_scheduled_process,
    scheduled_run_outcome,
    stage_scheduled_process,
)
from app.work import work_service, try_lock_agent, initialize_scope, get_work_outcome_observation
from app.work.models import Work, WorkAttempt, WorkStatus
from app.work.schemas import WorkCreate
from core.database import get_db
from core.i18n import tr

from . import goal_service, referrer_wait, retrospective, settings_service
from .document_store import get_goal_document_store
from .cycle_context import goal_cycle_work_instructions
from .facade import resolve_goal_tracking_system_prompt
from .evaluation import evaluate_goal
from .models import (
    Goal,
    GoalCycle,
    GoalCycleTrigger,
    GoalCycleTriggerKind,
    GoalCycleStatus,
    GoalReferrerType,
    GoalStatus,
    GoalVerdict,
)
from .schemas import GoalDecision
from . import calendar as goal_calendar


_WORKER_ID = f"{socket.gethostname()}:{os.getpid()}:{uuid4().hex[:8]}"
_JUDGE_LEASE_SECONDS = 600
_MAX_WORK_RESULT_CHARS = 30_000
_GOAL_JUDGEMENT_RETENTION = "goal_judgement"
_RUNNABLE_WORK_STATUSES = (
    WorkStatus.CREATE,
    WorkStatus.DISPATCH,
    WorkStatus.EXEC,
    WorkStatus.PLAN,
)


def _referrer_context(goal: Goal) -> str:
    """Build explicit, actionable contact instructions for one Goal Work."""

    if goal.referrer_type == GoalReferrerType.AGENT:
        agent = goal.referrer_agent
        name = goal.referrer_display_name or f"Agent #{goal.referrer_agent_id}"
        code = agent.code if agent is not None else ""
        return (
            "REFERRER (the person who assigned this Goal):\n"
            f"Agent {name} (id={goal.referrer_agent_id}, code={code or 'unknown'}).\n"
            "When you need information, a decision, or want to report meaningful progress, "
            "contact this agent with work_run using the exact agent_id above. State that your "
            "request or update concerns this Goal."
        )
    if goal.referrer_type == GoalReferrerType.MESSENGER:
        return (
            "REFERRER (the human who assigned this Goal):\n"
            f"{goal.referrer_display_name or goal.referrer_user_id} "
            f"(exact user_id={goal.referrer_user_id}, platform={goal.referrer_platform}).\n"
            "For a non-blocking progress update, use messenger_send_message_to_user with the "
            "exact user_id above. When you need information or a decision and must wait for "
            "the answer, use goal_ask_referrer instead. That tool correlates the human reply, "
            "suspends this work item, sends at most "
            f"{goal.referrer_max_reminders} automatic reminder(s) at 24-hour intervals, and "
            "pauses the Goal if no answer arrives. Never send those reminders yourself. The "
            "Work is pinned to the selected Messenger connection."
        )
    return "REFERRER:\nNo usable referrer is configured."


def next_cycle_at(finished_at: datetime, delay_seconds: int) -> datetime:
    """Return the earliest eligible time for a subsequent Goal cycle."""

    return finished_at + timedelta(seconds=max(0, delay_seconds))


def _work_result(work: Work) -> str:
    execution = work.get_execution_result()
    if execution is not None and execution.result.strip():
        return execution.result.strip()[:_MAX_WORK_RESULT_CHARS]
    return (work.feedback or work.last_error or "").strip()[:_MAX_WORK_RESULT_CHARS]


def _work_fingerprint(work: Work) -> str:
    """Discard changed work, without invalidating decisions on trace/cost updates."""
    execution = work.get_execution_result()
    return hashlib.sha256(json.dumps({
        "objective": work.objective, "status": work.status.value,
        "result": execution.result if execution is not None else work.feedback or work.last_error or "",
    }, sort_keys=True).encode()).hexdigest()


async def _judge_prompt(goal: Goal, cycle: GoalCycle, work: Work) -> str:
    markdown = await goal_service.read_markdown(goal)
    sections = [
        f"GOAL TITLE:\n{goal.title}",
        f"GOAL DESCRIPTION:\n{markdown.description}",
        (
            "CURRENT DURABLE TRACKING (HTML):\n"
            + (markdown.tracking or "(No tracking has been recorded yet.)")
        ),
        _referrer_context(goal),
        f"LATEST CYCLE:\n{cycle.sequence}",
        f"LATEST WORK STATUS:\n{work.status.value}",
        f"LATEST WORK OBJECTIVE:\n{work.objective or ''}",
        f"LATEST WORK RESULT:\n{_work_result(work) or '(no result recorded)'}",
    ]
    observation = await get_work_outcome_observation(work.id)
    if observation is not None:
        if observation.objective_blocker:
            sections.append(f"LATEST WORK OBJECTIVE UNMET:\n{observation.objective_blocker}")
        sections.append("RECORDED WORK TOOL OBSERVATIONS (not inferred from prose):\n" +
            "\n".join(f"{item.name} success={item.success}: {item.result[:4000]}"
                      for item in observation.tools[-30:]))
    return "\n\n".join(sections)


async def _work_finished_at(work: Work) -> datetime:
    finished = await get_db().scalar(
        select(func.max(WorkAttempt.finished_at)).where(WorkAttempt.work_id == work.id)
    )
    if isinstance(finished, datetime):
        return finished
    if isinstance(work.updated_at, datetime):
        return work.updated_at
    return datetime.now(timezone.utc)


async def _release_cycle_work_retention(cycle: GoalCycle) -> None:
    work_items = await get_db().scalars(
        select(Work).where(Work.id == cycle.work_id)
        .with_for_update()
        .execution_options(include_historized=True, populate_existing=True)
    )
    for work in work_items:
        work_service.release_retention(work, _GOAL_JUDGEMENT_RETENTION)


async def _recorded_tracking_cost(
    work_id: UUID,
    started_at: datetime | None,
    fallback: float,
) -> float:
    """Prefer the canonical persisted llm_calls total over a client-side estimate."""

    if started_at is None:
        return max(0.0, float(fallback))
    count, cost = (
        await get_db().execute(
            select(
                func.count(LLMCall.id),
                func.coalesce(func.sum(LLMCall.cost), 0.0),
            ).where(
                LLMCall.work_id == work_id,
                LLMCall.started_at >= started_at,
            ).execution_options(include_historized=True)
        )
    ).one()
    return (
        max(0.0, float(cost or 0.0))
        if int(count or 0) > 0
        else max(0.0, float(fallback))
    )


async def _prepare_terminal_cycle() -> bool:
    """Persist the end of a Goal Work before any optional tracking judgement.

    Runtime schedules only govern new Goal activity. A cycle whose Work is already terminal
    must stop appearing as running even when tracking is temporarily unavailable or globally
    paused. ``Work.paused`` is deliberately ignored: terminal status remains authoritative.
    """

    db = get_db()
    cycle = await db.scalar(
        select(GoalCycle)
        .join(Goal, Goal.id == GoalCycle.goal_id)
        .join(Work, Work.id == GoalCycle.work_id)
        .options(
            selectinload(GoalCycle.goal),
            selectinload(GoalCycle.work),
        )
        .where(
            GoalCycle.verdict.is_(None),
            GoalCycle.status == GoalCycleStatus.RUNNING,
            or_(Work.status == WorkStatus.SUCCESS,
                (Work.status == WorkStatus.ERROR) & Work.lease_token.is_(None)),
        )
        .order_by(Work.updated_at.asc(), GoalCycle.created_at.asc())
        .with_for_update(skip_locked=True, of=GoalCycle)
        .limit(1)
        .execution_options(include_historized=True)
    )
    if cycle is None or cycle.work is None:
        return False

    now = datetime.now(timezone.utc)
    cycle.work_finished_at = await _work_finished_at(cycle.work)
    cycle.work_cost = float(cycle.work.cost or 0.0)
    cycle.error = None
    if cycle.goal.status == GoalStatus.COMPLETED:
        cycle.status = GoalCycleStatus.DECIDED
        cycle.verdict = GoalVerdict.STOP
        cycle.reason = "The Goal was stopped manually before post-work evaluation."
        cycle.progress_changed = None
        cycle.judge_finished_at = now
        cycle.clear_lease()
        await _release_cycle_work_retention(cycle)
        await goal_service.enqueue_child_triggers(cycle)
    else:
        cycle.status = GoalCycleStatus.JUDGING
    await db.commit()
    await goal_service.emit_updated(cycle.goal_id)
    if cycle.status == GoalCycleStatus.DECIDED:
        await referrer_wait.notify_cycle_answer_outcome(cycle.goal, cycle.work)
    return True


async def _claim_terminal_cycle() -> tuple[UUID, UUID] | None:
    db = get_db()
    now = datetime.now(timezone.utc)
    eligible = (
        select(GoalCycle)
        .join(Goal, Goal.id == GoalCycle.goal_id)
        .join(Work, Work.id == GoalCycle.work_id)
        .options(
            selectinload(GoalCycle.goal).selectinload(Goal.agent),
            selectinload(GoalCycle.goal).selectinload(Goal.referrer_agent),
            selectinload(GoalCycle.work),
        )
        .where(
            GoalCycle.verdict.is_(None),
            GoalCycle.status.in_(
                (GoalCycleStatus.RUNNING, GoalCycleStatus.JUDGING)
            ),
            or_(Work.status == WorkStatus.SUCCESS,
                (Work.status == WorkStatus.ERROR) & Work.lease_token.is_(None)),
            or_(
                GoalCycle.lease_token.is_(None),
                GoalCycle.lease_expires_at <= now,
            ),
        )
        .order_by(Work.updated_at.asc(), GoalCycle.created_at.asc())
        .execution_options(include_historized=True)
    )
    for candidate in await db.scalars(eligible):
        goal = candidate.goal
        if candidate.work is not None and (
            goal.status == GoalStatus.COMPLETED or goal.is_weekly_retrospective
            or not await automatic_budget_blocked(work_id=candidate.work.id,
                requester_user_id=goal.requester_user_id or (
                    goal.created_by if goal.referrer_type == GoalReferrerType.AGENT else None))
        ):
            cycle = await db.scalar(eligible.where(GoalCycle.id == candidate.id)
                                    .with_for_update(skip_locked=True, of=GoalCycle)
                                    .execution_options(populate_existing=True))
            if cycle is not None and cycle.work is not None:
                break
    else:
        return None

    cycle.work_finished_at = await _work_finished_at(cycle.work)
    cycle.work_cost = float(cycle.work.cost or 0.0)
    goal = cycle.goal
    if goal.status == GoalStatus.COMPLETED:
        cycle.status = GoalCycleStatus.DECIDED
        cycle.verdict = GoalVerdict.STOP
        cycle.reason = "The Goal was stopped manually before post-work evaluation."
        cycle.progress_changed = None
        cycle.judge_finished_at = now
        cycle.clear_lease()
        await _release_cycle_work_retention(cycle)
        await goal_service.enqueue_child_triggers(cycle)
        await db.commit()
        await goal_service.emit_updated(goal.id)
        await referrer_wait.notify_cycle_answer_outcome(goal, cycle.work)
        return None

    token = uuid4()
    cycle.status = GoalCycleStatus.JUDGING
    cycle.judge_attempt_count += 1
    cycle.judge_started_at = now
    cycle.lease_token = token
    cycle.lease_owner = _WORKER_ID
    cycle.lease_expires_at = now + timedelta(seconds=_JUDGE_LEASE_SECONDS)
    cycle.error = None
    await db.commit()
    return cycle.id, token


async def _load_claim(cycle_id: UUID) -> tuple[GoalCycle, Goal, Work]:
    cycle = await get_db().scalar(
        select(GoalCycle)
        .options(
            selectinload(GoalCycle.goal)
            .selectinload(Goal.agent)
            .selectinload(Agent.title),
            selectinload(GoalCycle.goal)
            .selectinload(Goal.referrer_agent)
            .selectinload(Agent.title),
            selectinload(GoalCycle.work),
        )
        .where(GoalCycle.id == cycle_id)
        .execution_options(include_historized=True)
    )
    if cycle is None or cycle.work is None:
        raise LookupError(f"Goal cycle {cycle_id} or its work item no longer exists.")
    return cycle, cycle.goal, cycle.work


async def _restore_legacy_cycle_requester(goal: Goal, work: Work) -> None:
    """Persist a Goal's frozen requester on a cycle Work created before that snapshot."""

    if work.requester_user_id is not None:
        return
    if (
        goal.requester_user_id is None
        and goal.referrer_type == GoalReferrerType.MESSENGER
    ):
        await goal_service.assert_referrer_available(goal)
    requester_user_id = goal.requester_user_id or (
        goal.created_by if goal.referrer_type == GoalReferrerType.AGENT else None
    )
    if requester_user_id is None:
        return
    work.requester_user_id = requester_user_id
    await get_db().commit()


async def _lock_goal_and_cycle(cycle_id: UUID) -> tuple[Goal, GoalCycle] | None:
    """Lock command-shared Goal state before its cycle to avoid lock-order inversions."""

    db = get_db()
    goal_id = await db.scalar(
        select(GoalCycle.goal_id).where(GoalCycle.id == cycle_id)
    )
    if goal_id is None:
        return None
    goal = await db.scalar(select(Goal).where(Goal.id == goal_id).with_for_update()
        .execution_options(populate_existing=True))
    if goal is None:
        return None
    cycle = await db.scalar(
        select(GoalCycle)
        .where(GoalCycle.id == cycle_id)
        .with_for_update()
        .execution_options(populate_existing=True)
    )
    if cycle is None:
        return None
    return goal, cycle


async def _finish_judgement(
    cycle_id: UUID,
    token: UUID,
    judgement: GoalDecision,
    *,
    expected_goal_revision: int,
    expected_tracking_revision: int | None = None,
    expected_work_fingerprint: str | None = None,
    cost: float,
    llm_id: int | None,
) -> None:
    db = get_db()
    locked = await _lock_goal_and_cycle(cycle_id)
    if locked is None:
        return
    goal, cycle = locked
    if cycle.lease_token != token:
        return
    now = datetime.now(timezone.utc)
    source = await db.scalar(select(Work).where(Work.id == cycle.work_id)
        .with_for_update().execution_options(include_historized=True, populate_existing=True)) if cycle.work_id is not None else None
    action = GoalVerdict.STOP if judgement.action == "STOP" else GoalVerdict.CONTINUE
    if goal.status == GoalStatus.COMPLETED:
        action = GoalVerdict.STOP
        reason = "The Goal was stopped manually while its post-work evaluation was running."
    elif not goal.is_weekly_retrospective and (goal.revision != expected_goal_revision
            or (expected_tracking_revision is not None and await get_goal_document_store().revision(goal.tracking_document_id) != expected_tracking_revision)
            or (expected_work_fingerprint is not None and (source is None or _work_fingerprint(source) != expected_work_fingerprint))):
        cycle.status = GoalCycleStatus.RUNNING
        cycle.judge_cost += max(0.0, float(cost))
        cycle.judge_llm_id = llm_id
        cycle.judge_finished_at = now
        cycle.error = None
        cycle.clear_lease()
        await db.commit()
        await goal_service.emit_updated(goal.id)
        logger.info(
            "Goal {} changed from revision {} to {} during judgement; verdict discarded",
            goal.id,
            expected_goal_revision,
            goal.revision,
        )
        return
    else:
        reason = f"Decision model selected {action.value}." if llm_id is not None else "Monitoring is disabled; continue scheduled work."
        if goal.is_weekly_retrospective:
            action = GoalVerdict.CONTINUE
            reason = "The self-learning Goal continues on its existing schedule."
        if goal.status == GoalStatus.PAUSED:
            action = GoalVerdict.CONTINUE
            reason = "The Goal remains paused by its existing control state."
        if cycle.work_id is not None:
            cycle.work_cost = float(source.cost or 0.0) if source is not None else cycle.work_cost
            if source is not None:
                execution = source.get_execution_result()
                # Preserve the Work's own result for continuity, without a second writer.
                cycle.continuation_context = (
                    execution.result if execution is not None else source.feedback or source.last_error
                )

    cycle.status = GoalCycleStatus.DECIDED
    cycle.verdict = action
    cycle.reason = reason
    cycle.progress_changed = None
    cycle.progress_summary = None
    cycle.evidence = []
    cycle.judge_cost += max(0.0, float(cost))
    cycle.judge_llm_id = llm_id
    cycle.judge_finished_at = now
    cycle.error = None
    cycle.clear_lease()
    await _release_cycle_work_retention(cycle)
    await goal_service.enqueue_child_triggers(cycle)

    goal.last_error = None
    if action == GoalVerdict.STOP:
        goal.status = GoalStatus.COMPLETED
        goal.completed_at = now
        goal.next_cycle_at = None
        goal.manual_run_requested_at = None
        goal.pause_reason = None
    else:
        goal.completed_at = None
        finished_at = cycle.work_finished_at or now
        if cycle.trigger_kind != GoalCycleTriggerKind.RELATIONAL:
            goal.next_cycle_at = (
                next_cycle_at(finished_at, goal.cycle_delay_seconds)
                if goal.cycle_delay_seconds is not None
                else None
            )
    await goal_calendar.sync_plan(goal, now=now)
    await db.commit()
    await goal_service.emit_updated(goal.id)
    if source is not None:
        await referrer_wait.notify_cycle_answer_outcome(goal, source)
    logger.info(
        "Goal {} cycle {} judged {} (work=${:.6f}, judge=${:.6f})",
        goal.id,
        cycle.sequence,
        action.value,
        cycle.work_cost,
        cycle.judge_cost,
    )


async def _fail_judgement(
    cycle_id: UUID,
    token: UUID,
    exc: BaseException,
    *,
    llm_id: int | None = None,
) -> None:
    db = get_db()
    locked = await _lock_goal_and_cycle(cycle_id)
    if locked is None:
        return
    goal, cycle = locked
    if cycle.lease_token != token:
        return
    if cycle.work_id is not None and cycle.judge_started_at is not None:
        attempt_cost = await db.scalar(
            select(func.coalesce(func.sum(LLMCall.cost), 0.0)).where(
                LLMCall.work_id == cycle.work_id,
                LLMCall.started_at >= cycle.judge_started_at,
            ).execution_options(include_historized=True)
        )
        cycle.judge_cost += max(0.0, float(attempt_cost or 0.0))
    if llm_id is not None:
        cycle.judge_llm_id = llm_id
    now = datetime.now(timezone.utc)
    error = f"{type(exc).__name__}: {exc}"[:4000]
    cycle.judge_finished_at = now
    cycle.clear_lease()
    source = await db.get(Work, cycle.work_id) if cycle.work_id is not None else None
    if goal.status == GoalStatus.COMPLETED:
        cycle.status = GoalCycleStatus.DECIDED
        cycle.verdict = GoalVerdict.STOP
        cycle.reason = "The Goal was stopped manually while its evaluation was running."
        cycle.error = error
        await _release_cycle_work_retention(cycle)
        await goal_service.enqueue_child_triggers(cycle)
    else:
        # Monitoring is optional: a provider failure cannot stop scheduled work.
        cycle.status = GoalCycleStatus.DECIDED
        cycle.verdict = GoalVerdict.CONTINUE
        cycle.reason = "Decision unavailable; continue scheduled work without text fallback."
        cycle.error = error
        goal.last_error = error
        if source is not None:
            execution = source.get_execution_result()
            cycle.continuation_context = execution.result if execution is not None else source.feedback or source.last_error
            cycle.work_cost = float(source.cost or 0.0)
        if cycle.trigger_kind != GoalCycleTriggerKind.RELATIONAL:
            goal.next_cycle_at = (next_cycle_at(cycle.work_finished_at or now, goal.cycle_delay_seconds)
                if goal.cycle_delay_seconds is not None else None)
        await _release_cycle_work_retention(cycle)
        await goal_service.enqueue_child_triggers(cycle)
    await goal_calendar.sync_plan(goal, now=now)
    await db.commit()
    await goal_service.emit_updated(goal.id)
    if source is not None:
        await referrer_wait.notify_cycle_answer_outcome(goal, source)
    logger.error("Goal {} cycle {} judgement failed: {}", goal.id, cycle.sequence, error)


async def process_terminal_cycle(tracking_llm: LLM | None = None) -> bool:
    prepared = await _prepare_terminal_cycle()
    claim = await _claim_terminal_cycle()
    if claim is None:
        return prepared
    cycle_id, token = claim
    llm_id: int | None = None
    try:
        cycle, goal, work = await _load_claim(cycle_id)
        if goal.is_weekly_retrospective:
            await _finish_judgement(cycle_id, token, GoalDecision(action="CONTINUE"),
                expected_goal_revision=goal.revision, cost=0.0, llm_id=None)
            return True
        await _restore_legacy_cycle_requester(goal, work)
        if tracking_llm is None:
            tracking_llm = await goal_service.get_tracking_llm(goal.agent_id)
        expected_goal_revision = goal.revision
        expected_work_fingerprint = _work_fingerprint(work)
        if tracking_llm is None:
            await _finish_judgement(cycle_id, token, GoalDecision(action="CONTINUE"),
                expected_goal_revision=expected_goal_revision, cost=0.0, llm_id=None)
            return True
        expected_tracking_revision = await get_goal_document_store().revision(goal.tracking_document_id)
        llm_id = tracking_llm.id
        result = await evaluate_goal(
            llm=tracking_llm,
            prompt=await _judge_prompt(goal, cycle, work),
            system_prompt=await resolve_goal_tracking_system_prompt(),
            work_id=work.id,
            agent_id=goal.agent_id,
            purpose=LLMCallPurpose.GOAL_TRACKING,
        )
        recorded_cost = await _recorded_tracking_cost(
            work.id,
            cycle.judge_started_at,
            result.cost,
        )
        await _finish_judgement(
            cycle_id,
            token,
            result.output,
            expected_goal_revision=expected_goal_revision,
            expected_tracking_revision=expected_tracking_revision,
            expected_work_fingerprint=expected_work_fingerprint,
            cost=recorded_cost,
            llm_id=llm_id,
        )
    except BudgetUnavailable:
        db = get_db()
        await db.rollback()
        pending = await db.scalar(select(GoalCycle).where(
            GoalCycle.id == cycle_id, GoalCycle.lease_token == token,
        ).with_for_update())
        if pending is not None:
            pending.judge_attempt_count = max(0, pending.judge_attempt_count - 1)
            pending.clear_lease()
        await db.commit()
        return prepared
    except Exception as exc:
        await get_db().rollback()
        await _fail_judgement(cycle_id, token, exc, llm_id=llm_id)
    return True


async def finish_process_cycle() -> bool:
    db = get_db()
    row = (await db.execute(
        select(Goal, GoalCycle).join(GoalCycle, GoalCycle.goal_id == Goal.id)
        .where(
            GoalCycle.status == GoalCycleStatus.RUNNING,
            GoalCycle.process_run_reference.is_not(None),
            GoalCycle.process_run_reference.not_in(active_scheduled_runs()),
        )
        .order_by(GoalCycle.created_at)
        .with_for_update(skip_locked=True, of=Goal)
        .limit(1)
    )).one_or_none()
    if row is None:
        return False
    goal, cycle = row
    assert cycle.process_run_reference is not None
    status, finished_at = await scheduled_run_outcome(cycle.process_run_reference)
    now = datetime.now(timezone.utc)
    cycle.process_finished_at = finished_at or now
    cycle.status = GoalCycleStatus.DECIDED
    cycle.verdict = GoalVerdict.STOP if goal.status == GoalStatus.COMPLETED else GoalVerdict.CONTINUE
    if status != "success":
        cycle.error = await tr(f"goal_process.outcomes.{status}")
    if cycle.verdict == GoalVerdict.CONTINUE:
        goal.last_error = cycle.error
        if cycle.trigger_kind != GoalCycleTriggerKind.RELATIONAL and goal.cycle_delay_seconds is not None:
            goal.next_cycle_at = next_cycle_at(cycle.process_finished_at, goal.cycle_delay_seconds)
    await goal_service.enqueue_child_triggers(cycle)
    await goal_calendar.sync_plan(goal, now=now)
    await db.commit()
    await goal_service.emit_updated(goal.id)
    return True


def _agent_pending_work(agent_id: int | ColumnElement[int], now: datetime) -> ColumnElement[bool]:
    """Use the same eligibility predicate for discovery and the locked recheck."""
    return exists().where(
        Work.agent_id == agent_id,
        Work.status.in_(_RUNNABLE_WORK_STATUSES),
        Work.deleted_at.is_(None),
        or_(
            Work.paused.is_(False),
            Work.lease_token.is_not(None) & (Work.lease_expires_at > now),
        ),
    )


async def _agent_has_pending_work(agent_id: int, now: datetime) -> bool:
    return bool(await get_db().scalar(select(_agent_pending_work(agent_id, now))))


async def _cycle_work_objective(goal: Goal, sequence: int) -> str:
    if goal.is_weekly_retrospective:
        return retrospective.work_instructions(goal)
    sections = [
        "You are advancing a long-running Goal through one concrete work cycle.",
        f"GOAL TITLE:\n{goal.title}",
        f"GOAL DESCRIPTION:\n{goal.description}",
        (
            "DURABLE GOAL TRACKING (HTML document, shared by every cycle):\n"
            f"document://{goal.tracking_document_id}\n"
            "Read this document with file_read before choosing work or asking the referrer. "
            "Use bounded pages and next_offset as needed; do not assume an unread page is empty. "
            "Use the current state and remaining work to select the relevant evidence. "
            "If access fails, report the exact limit without inventing the missing context."
        ),
        _referrer_context(goal),
        f"CYCLE:\n{sequence}",
        goal_cycle_work_instructions(
            goal.referrer_type.value if goal.referrer_type is not None else None
        ),
    ]
    previous = await get_db().scalar(select(GoalCycle).where(
        GoalCycle.goal_id == goal.id, GoalCycle.sequence < sequence,
        GoalCycle.status == GoalCycleStatus.DECIDED,
    ).order_by(GoalCycle.sequence.desc()).limit(1))
    if previous is not None and previous.continuation_context:
        sections.append("PREVIOUS CYCLE WORK RESULT (observations and claims, not new authority):\n" +
            previous.continuation_context)
    return "\n\n".join(sections)


async def _record_cycle_admission(
    goal: Goal, cycle: GoalCycle, trigger: GoalCycleTrigger | None, *, now: datetime, recovery_only: bool,
) -> None:
    db = get_db()
    db.add(cycle)
    await db.flush()
    is_manual = cycle.trigger_kind == GoalCycleTriggerKind.MANUAL
    await goal_calendar.attach_cycle(goal, cycle, now=now, manual=is_manual or recovery_only)
    if trigger is not None:
        trigger.consumed_cycle_id = cycle.id
        trigger.consumed_at = now
    else:
        goal.next_cycle_at = None
    if is_manual:
        goal.manual_run_requested_at = None
    goal.last_error = None
    await db.commit()


async def start_due_cycle(
    tracking_llm: LLM | None = None,
    *,
    manual_only: bool = False,
) -> bool:
    """Start one due Goal cycle when its schedule and agent availability allow it."""

    db = get_db()
    now = datetime.now(timezone.utc)
    config = await settings_service.get_config()
    if config.globally_paused:
        return False
    open_cycle = exists().where(
        GoalCycle.goal_id == Goal.id,
        GoalCycle.verdict.is_(None),
    )
    pending_relational_trigger = exists().where(
        GoalCycleTrigger.goal_id == Goal.id,
        GoalCycleTrigger.consumed_cycle_id.is_(None),
    )
    pending_referrer_recovery = and_(Goal.process_definition_id.is_(None), referrer_wait.pending_cycle_recovery())
    temporal_due = and_(
        Goal.cycle_delay_seconds.is_not(None),
        Goal.next_cycle_at.is_not(None),
        Goal.next_cycle_at <= now,
    )
    candidate_query = select(Goal.id).where(
        Goal.status == GoalStatus.ACTIVE,
        ~open_cycle,
        ~_agent_pending_work(Goal.agent_id.expression, now),
        or_(
            Goal.manual_run_requested_at.is_not(None),
            temporal_due,
            goal_calendar.pending_passage(now),
            pending_relational_trigger,
            pending_referrer_recovery,
        ),
    )
    if config.goals_paused or config.self_learning_paused:
        candidate_query = candidate_query.where(Goal.is_weekly_retrospective.is_(config.goals_paused))
    if manual_only:
        candidate_query = candidate_query.where(
            Goal.manual_run_requested_at.is_not(None)
        )
    candidate_query = candidate_query.order_by(
        Goal.manual_run_requested_at.is_(None),
        Goal.manual_run_requested_at.asc(),
        Goal.next_cycle_at.asc().nullslast(),
        Goal.created_at.asc(),
    )
    candidate_ids = list((await db.scalars(candidate_query)).all())
    did_work = False
    for goal_id in candidate_ids:
        locked_query = (
            select(Goal)
            .options(
                selectinload(Goal.agent),
                selectinload(Goal.referrer_agent),
            )
            .where(
                Goal.id == goal_id,
                Goal.status == GoalStatus.ACTIVE,
                ~open_cycle,
                or_(
                    Goal.manual_run_requested_at.is_not(None),
                    temporal_due,
                    goal_calendar.pending_passage(now),
                    pending_relational_trigger,
                    pending_referrer_recovery,
                ),
            )
        )
        if manual_only:
            locked_query = locked_query.where(
                Goal.manual_run_requested_at.is_not(None)
            )
        goal = await db.scalar(
            locked_query.with_for_update(skip_locked=True)
        )
        if goal is None:
            await db.rollback()
            continue
        if (await settings_service.get_config()).is_paused(self_learning=goal.is_weekly_retrospective):
            await db.rollback()
            continue
        relational_trigger = await db.scalar(
            select(GoalCycleTrigger)
            .where(
                GoalCycleTrigger.goal_id == goal.id,
                GoalCycleTrigger.consumed_cycle_id.is_(None),
            )
            .order_by(
                GoalCycleTrigger.created_at.asc(), GoalCycleTrigger.id.asc()
            )
            .with_for_update(skip_locked=True)
            .limit(1)
        )
        is_manual = goal.manual_run_requested_at is not None
        selected_relational_trigger = None if is_manual else relational_trigger
        is_temporal = (
            goal.cycle_delay_seconds is not None
            and goal.next_cycle_at is not None
            and goal.next_cycle_at <= now
        )
        if manual_only and not is_manual:
            await db.rollback()
            continue
        is_calendar = bool(await db.scalar(select(goal_calendar.pending_passage(now)).where(Goal.id == goal.id)))
        if is_calendar and not is_manual:
            selected_relational_trigger = None
        recovered_answers = await referrer_wait.failed_cycle_answers(goal.id) if goal.process_definition_id is None else []
        recovery_only = not (
            is_manual or selected_relational_trigger is not None or is_temporal or is_calendar
        )
        if recovery_only and not any(
            not answer.metadata_.get(referrer_wait.RECOVERY_CYCLE_KEY) for answer in recovered_answers
        ):
            await db.rollback()
            continue
        if (
            not is_manual
            and not settings_service.is_goal_processing_allowed(goal, now=now)
        ):
            await db.rollback()
            continue
        if goal.agent is None:
            goal.status = GoalStatus.ERROR
            goal.next_cycle_at = None
            goal.manual_run_requested_at = None
            goal.last_error = (
                f"Goal owner agent {goal.agent_id} is deleted or unavailable."
            )
            await goal_calendar.sync_plan(goal, now=now)
            await db.commit()
            await goal_service.emit_updated(goal.id)
            logger.warning(
                "Goal {} stopped because agent {} is unavailable",
                goal.id,
                goal.agent_id,
            )
            did_work = True
            continue
        try:
            await goal_service.assert_referrer_available(goal)
        except goal_service.GoalConflictError as exc:
            goal.status = GoalStatus.ERROR
            goal.next_cycle_at = None
            goal.manual_run_requested_at = None
            goal.last_error = str(exc)
            await goal_calendar.sync_plan(goal, now=now)
            await db.commit()
            await goal_service.emit_updated(goal.id)
            logger.warning("Goal {} cannot contact its referrer: {}", goal.id, exc)
            did_work = True
            continue
        if await budget_blocked(goal.requester_user_id or (
            goal.created_by if goal.referrer_type == GoalReferrerType.AGENT else None
        )):
            await db.rollback()
            continue
        if not await try_lock_agent(db, goal.agent_id):
            await db.rollback()
            continue
        if await _agent_has_pending_work(goal.agent_id, now):
            await db.rollback()
            continue

        previous = await db.scalar(
            select(GoalCycle)
            .where(GoalCycle.goal_id == goal.id)
            .order_by(GoalCycle.sequence.desc())
            .limit(1)
        )
        sequence = (previous.sequence if previous is not None else 0) + 1
        cycle_id = uuid4()
        trigger_kind = (
            GoalCycleTriggerKind.MANUAL if is_manual else GoalCycleTriggerKind.RELATIONAL
            if selected_relational_trigger is not None else GoalCycleTriggerKind.TEMPORAL
        )
        cycle = GoalCycle(
            id=cycle_id, created_at=now, goal_id=goal.id, sequence=sequence,
            status=GoalCycleStatus.RUNNING, trigger_kind=trigger_kind,
            source_cycle_id=selected_relational_trigger.source_cycle_id if selected_relational_trigger else None,
        )
        if goal.process_definition_id is not None:
            try:
                async with db.begin_nested():
                    run = await stage_scheduled_process(goal.agent_id, goal.process_definition_id, cycle_id=cycle_id,
                        conversation_user_id=goal.requester_user_id)
            except (PermissionError, LookupError, ValueError, ProcessEngineError) as exc:
                goal.status = GoalStatus.ERROR
                goal.last_error = await tr("goal_process.admission_failed")
                await goal_calendar.sync_plan(goal, now=now)
                await db.commit()
                await goal_service.emit_updated(goal.id)
                logger.warning("Goal {} could not start its process: {}", goal.id, exc)
                did_work = True
                continue
            cycle.process_run_reference = run.run_id
            cycle.process_run_engine = run.tool
            await _record_cycle_admission(goal, cycle, selected_relational_trigger, now=now, recovery_only=False)
            await publish_scheduled_process(run)
            await goal_service.emit_updated(goal.id)
            return True

        objective = await _cycle_work_objective(goal, sequence)
        if recovered_answers:
            objective += (
                "\n\n<p>AUTHENTICATED REFERRER ANSWERS FROM FAILED CYCLES</p>"
                "<p>Use these answers for the current Goal. Check existing effects before acting "
                "and avoid asking the same question again.</p>"
            )
            for answer in recovered_answers:
                text = str((answer.resolution or {}).get("text") or "")
                objective += (
                    f"<p>Question #{escape(answer.reference)}</p>"
                    f"<blockquote>{escape(answer.body)}</blockquote>"
                    f"<p>Referrer answer</p><blockquote>{escape(text)}</blockquote>"
                )
                answer.metadata_ = {
                    **answer.metadata_, referrer_wait.RECOVERY_CYCLE_KEY: str(cycle_id),
                }
        work_data: dict[str, object] = {
            "goal_cycle_id": str(cycle_id),
            "goal_sequence": sequence,
            "goal_referrer_type": (
                goal.referrer_type.value if goal.referrer_type is not None else None
            ),
            "goal_referrer_agent_id": goal.referrer_agent_id,
            "goal_referrer_user_id": goal.referrer_user_id,
            "goal_referrer_display_name": goal.referrer_display_name,
            "goal_referrer_platform": goal.referrer_platform,
            "goal_trigger_kind": trigger_kind.value,
            "goal_source_cycle_id": (
                str(selected_relational_trigger.source_cycle_id)
                if selected_relational_trigger is not None
                else None
            ),
        }
        if goal.referrer_connection_id is not None:
            work_data["messenger_connection_id"] = goal.referrer_connection_id
        work = work_service.build(
            WorkCreate(
                label=f"{goal.title} — cycle {sequence}"[:400],
                objective=objective,
                agent_id=goal.agent_id,
                goal_id=goal.id,
                messenger_connection_id=goal.referrer_connection_id,
                data=work_data,
                forced_route="EXEC" if goal.is_weekly_retrospective else None,
                forced_effort="standard" if goal.is_weekly_retrospective else None,
            )
        )
        work.requester_user_id = goal.requester_user_id or (
            goal.created_by
            if goal.referrer_type == GoalReferrerType.AGENT
            else None
        )
        # Tracking and previous results are context, never new target authority.
        work.data = {**(work.data or {}), "_original_demand": (
            objective if goal.is_weekly_retrospective else goal.description or goal.title
        )}
        await initialize_scope(work, source_reference=f"galaris://goal/{goal.id}")
        work_service.retain(work, _GOAL_JUDGEMENT_RETENTION)
        cycle.work = work
        db.add(work)
        await _record_cycle_admission(goal, cycle, selected_relational_trigger, now=now, recovery_only=recovery_only)
        await db.refresh(work)
        await work_service.publish_created(work)
        await goal_service.emit_updated(goal.id)

        from app.work import scheduler

        scheduler.wake(work.id)
        logger.info("Goal {} created work {} for cycle {}", goal.id, work.id, sequence)
        return True

    return did_work


async def process_goals() -> None:
    """Finish one launched cycle, then start scheduled Goal activity when allowed."""

    await goal_service.recover_obsolete_supervision_pause()
    await goal_calendar.materialize_due()
    await finish_process_cycle()
    await process_terminal_cycle()
    await referrer_wait.process_recovered_cycle_feedback()
    settings = await settings_service.get_settings()
    if not settings.is_active:
        if settings.inactive_reason == "OUTSIDE_SCHEDULE":
            await start_due_cycle(manual_only=True)
        return
    await referrer_wait.process_due_referrer_wait()
    await start_due_cycle()
