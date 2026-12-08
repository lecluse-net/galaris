"""Durable work scheduler.

The scheduler keeps no domain state in memory. It reads the next action from PostgreSQL,
executes one step, and repeats. Persisted phases are sufficient to recover after a reload
or process crash.
"""

from __future__ import annotations

import asyncio
import os
import socket
import time
from collections import deque
from collections.abc import Awaitable, Callable
from datetime import datetime, timedelta, timezone
from dataclasses import dataclass
from typing import Any, cast
from uuid import UUID, uuid4

from loguru import logger
import logfire
from sqlalchemy import case, func, or_, select, update
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.sql.elements import ColumnElement

from core.params import runtime_settings
from core.database import get_db, get_db_session, watch_committed_changes
from core.i18n import default_language, is_supported, render_prompt, t
from app.agent.contracts import ReasoningDegenerationError, StaleAgentRunError
from app.work.models import NATIVE_TEXT_LEASE_OWNER, Work, WorkAttempt, WorkAttemptStatus, WorkStatus
from app.work.agent_slot import try_lock_agent
from .startup_timing import CLAIMED_AT_DATA_KEY, STARTUP_TIMING_DATA_KEY, startup_timing
from app.work.workflow import (
    WorkAction,
    WorkEvent,
    scheduler_action,
    transition,
)


_POLL_INTERVAL = 2.0
# Backstop for suspended parents after a lost wake-up or crash.
_RECONCILE_INTERVAL = 15.0
_last_reconcile = 0.0
_last_lease_recovery = 0.0
_scheduler_work: asyncio.Task[None] | None = None
_wake_event: asyncio.Event | None = None
_loop: asyncio.AbstractEventLoop | None = None
_watching_changes = False
_work_pending = False
_running: dict[UUID, asyncio.Task[None]] = {}
_running_agents: dict[UUID, int] = {}  # work_id -> agent_id for running actions
_activity_events: dict[UUID, asyncio.Event] = {}


@dataclass(frozen=True)
class _PeriodicJob:
    callback: Callable[[], Awaitable[object]]
    interval: float
    timeout: float


_periodic_jobs: dict[str, _PeriodicJob] = {}
_periodic_duration = logfire.metric_histogram("scheduler_periodic_duration_seconds", unit="s")
_periodic_outcomes = logfire.metric_counter("scheduler_periodic_runs_total")
_queue_wait = logfire.metric_histogram("work_initial_queue_wait_upper_bound_seconds", unit="s")
_preparation_duration = logfire.metric_histogram("work_objective_preparation_seconds", unit="s")
_admission_duration = logfire.metric_histogram("work_admission_seconds", unit="s")
_periodic_last_run: dict[str, float] = {}
_periodic_running: dict[str, asyncio.Task[None]] = {}
_fast_path: deque[UUID] = deque()
_fast_path_ids: set[UUID] = set()
_WORKER_ID = f"{socket.gethostname()}:{os.getpid()}:{uuid4().hex[:8]}"

ClaimedWork = tuple[UUID, WorkStatus, int, int, UUID]


def notify_work_activity(work_id: UUID) -> None:
    """Reset the local stall watchdog after durable progress was committed."""

    event = _activity_events.get(work_id)
    if event is not None:
        event.set()


def _work_language(work: Work) -> str:
    """Return the durable language stored on a work item."""

    data = work.data if isinstance(work.data, dict) else {}
    raw = str(data.get("language") or "").strip().lower()
    return raw if is_supported(raw) else default_language()


def _work_message(work: Work, key: str, **values: Any) -> str:
    """Render a scheduler message in the work's durable language."""

    return render_prompt(t(f"work_scheduler.{key}", _work_language(work)), **values)


class LeaseLostError(RuntimeError):
    """The lease was removed or durable cancellation was requested."""


class InlineClaimUnavailable(RuntimeError):
    """An interactive caller could not reserve a work item for immediate execution."""


_NETWORK_ERROR_MARKERS = (
    "temporary failure in name resolution",
    "name or service not known",
    "dns",
    "network is unreachable",
    "connection refused",
    "connection reset",
    "connection aborted",
    "client disconnected",
    "peer closed connection",
    "incomplete chunked read",
    "deconnect",  # Covers localized variants of “disconnected”.
    "server disconnected",
    "connecterror",
    "connecttimeout",
    "remoteprotocolerror",
    "readerror",
    "readtimeout",
    "pooltimeout",
    "http 502",
    "http 503",
    "http 504",
    "status_code: 502",
    "status_code: 503",
    "status_code: 504",
    "status_code: 529",
    "servers are currently overloaded",
    "overloaded_error",
    "provider_overloaded",
)
_RETRY_TRACE_ONLY_TOOLS = frozenset(
    {"approval", "budget_guard", "final_result", "thinking"}
)


def _is_network_failure(error: str) -> bool:
    """Return whether a transport failure warrants the longer retry window."""

    normalized = error.lower()
    return any(marker in normalized for marker in _NETWORK_ERROR_MARKERS)


def _retry_policy(error: str, consecutive_failures: int) -> tuple[int, float, bool]:
    """Return ``(max_attempts, delay, is_network)`` for the current failure."""

    network = _is_network_failure(error)
    max_attempts = (
        runtime_settings.WORK_NETWORK_MAX_ATTEMPTS
        if network
        else runtime_settings.WORK_ACTION_MAX_ATTEMPTS
    )
    base = (
        runtime_settings.WORK_NETWORK_RETRY_BASE_SECONDS
        if network
        else runtime_settings.WORK_ACTION_RETRY_BASE_SECONDS
    )
    cap = runtime_settings.WORK_NETWORK_RETRY_MAX_SECONDS if network else 300.0
    delay = float(
        min(base * (2 ** max(0, consecutive_failures - 1)), cap)
    )
    return max_attempts, delay, network


_maintenance_only = False


def start(*, maintenance_only: bool = False) -> None:
    """Start the scheduling loop if it is not already running."""
    global _scheduler_work, _wake_event, _loop, _watching_changes, _maintenance_only
    if _scheduler_work is not None and not _scheduler_work.done():
        return
    _loop = asyncio.get_running_loop()
    _maintenance_only = maintenance_only
    _wake_event = asyncio.Event()
    if not maintenance_only and not _watching_changes:
        watch_committed_changes({Work: (
            "status", "paused", "agent_id", "next_attempt_at", "lease_token", "deleted_at",
        )}, wake)
        _watching_changes = True
    _scheduler_work = asyncio.create_task(
        _run_loop(maintenance_only=maintenance_only), name="work-scheduler"
    )
    logger.info("Work scheduler started")


def is_running() -> bool:
    """Return whether the scheduler root loop is alive."""
    return _scheduler_work is not None and not _scheduler_work.done()


def register_periodic_job(
    name: str,
    callback: Callable[[], Awaitable[object]],
    *,
    interval: float,
    timeout: float = 900.0,
) -> None:
    """Host an application maintenance callback in the existing loop.

    Registration is idempotent and the callback receives its own database session. It runs in
    a separate asyncio work so network-bound outbox work never blocks agent scheduling.
    """
    if timeout <= 0:
        raise ValueError("A periodic job timeout must be positive")
    _periodic_jobs[name] = _PeriodicJob(callback, max(0.5, float(interval)), timeout)
    wake()


def unregister_periodic_job(name: str) -> None:
    _periodic_jobs.pop(name, None)
    _periodic_last_run.pop(name, None)


async def stop(*, drain_periodic: float = 0) -> None:
    """Stop the scheduling loop cleanly."""
    global _scheduler_work, _wake_event, _loop
    work = _scheduler_work
    _scheduler_work = None
    _wake_event = None
    _loop = None
    if work is None:
        return
    work.cancel()
    try:
        await work
    except asyncio.CancelledError:
        pass
    for running_work in list(_running.values()):
        running_work.cancel()
    if drain_periodic > 0 and _periodic_running:
        await asyncio.wait(tuple(_periodic_running.values()), timeout=drain_periodic)
    for periodic_work in list(_periodic_running.values()):
        periodic_work.cancel()
    if _running:
        await asyncio.gather(*_running.values(), return_exceptions=True)
    _running.clear()
    _running_agents.clear()
    if _periodic_running:
        await asyncio.gather(*_periodic_running.values(), return_exceptions=True)
    _periodic_running.clear()
    _fast_path.clear()
    _fast_path_ids.clear()
    logger.info("Work scheduler stopped")


def wake(
    work_id: UUID | str | None = None,
    *,
    delay: float = 0.0,
    fast: bool = False,
) -> None:
    """Wake the scheduler from any async or thread context.

    ``fast=True`` puts the work item in an in-memory priority queue for interactive RUN actions and
    conversation replies that should precede background work.
    """
    loop = _loop
    if loop is None or loop.is_closed():
        return

    work_uuid = UUID(str(work_id)) if work_id is not None else None

    def _wake() -> None:
        if fast and work_uuid is not None and not _maintenance_only:
            _queue_fast_path(work_uuid)
        _set_wake()

    if delay > 0:
        loop.call_soon_threadsafe(loop.call_later, delay, _wake)
    else:
        loop.call_soon_threadsafe(_wake)


def _queue_fast_path(work_id: UUID) -> None:
    if work_id in _fast_path_ids or work_id in _running:
        return
    _fast_path.append(work_id)
    _fast_path_ids.add(work_id)


def cancel(work_id: UUID | str) -> bool:
    """Cancel the in-memory scheduler action for a running work."""
    work_uuid = UUID(str(work_id))
    running = _running.get(work_uuid)
    cancelled = False
    if running is not None and not running.done():
        running.cancel()
        cancelled = True

    if work_uuid in _fast_path_ids:
        _fast_path_ids.discard(work_uuid)
        try:
            _fast_path.remove(work_uuid)
        except ValueError:
            pass
        cancelled = True
    return cancelled


def _set_wake() -> None:
    global _work_pending
    _work_pending = True
    event = _wake_event
    if event is not None:
        event.set()


async def _run_loop(*, maintenance_only: bool = False) -> None:
    global _work_pending
    scan_at = 0.0
    while True:
        try:
            event = _wake_event
            scan = not maintenance_only and (time.monotonic() >= scan_at or _work_pending)
            _work_pending = False
            if event is not None:
                # Clear before querying: a commit during the query must survive
                # until the next pass, not be erased on entry to the wait.
                event.clear()
            _schedule_periodic_jobs()
            if scan:
                did_work = await _fill_slots()
                if did_work:
                    scan_at = 0.0
                    continue
                await _reconcile_paused_parents()
                scan_at = time.monotonic() + await _next_scan_delay()
            # Maintenance keeps its own cadence without rescanning the work item
            # queue every time a periodic observer or outbox job is due.
            due = [] if maintenance_only else [scan_at]
            for name, job in _periodic_jobs.items():
                if name not in _periodic_running:
                    due.append(_periodic_last_run.get(name, 0.0) + job.interval)
            await _wait_for_work(timeout=max(0.0, min(due, default=time.monotonic() + 1) - time.monotonic()))
        except asyncio.CancelledError:
            raise
        except Exception:
            logger.exception("Work scheduler failed")
            await asyncio.sleep(_POLL_INTERVAL)


async def _next_scan_delay() -> float:
    """Honor persisted retry deadlines even after restart lost local timers."""
    now = datetime.now(timezone.utc)
    async with get_db_session() as db:
        next_retry = await db.scalar(Work.histo_filter(
            select(func.min(Work.next_attempt_at)).where(
                Work.paused.is_(False), Work.next_attempt_at > now,
                Work.status.in_((WorkStatus.CREATE, WorkStatus.DISPATCH, WorkStatus.PLAN)),
                Work.lease_owner.is_distinct_from(NATIVE_TEXT_LEASE_OWNER),
            )
        ))
    if next_retry is None:
        return _RECONCILE_INTERVAL
    return min(_RECONCILE_INTERVAL, max(0.01, (next_retry - now).total_seconds()))


def _schedule_periodic_jobs() -> None:
    now = time.monotonic()
    for name, job in tuple(_periodic_jobs.items()):
        running = _periodic_running.get(name)
        if running is not None and not running.done():
            continue
        if now - _periodic_last_run.get(name, 0.0) < job.interval:
            continue
        _periodic_last_run[name] = now
        work = asyncio.create_task(
            _run_periodic_job(name, job.callback, timeout=job.timeout), name=f"work-scheduler-periodic-{name}"
        )
        _periodic_running[name] = work
        work.add_done_callback(lambda done, job_name=name: _periodic_done(job_name, done))


async def _run_periodic_job(
    name: str, callback: Callable[[], Awaitable[object]], *, timeout: float = 900.0,
) -> None:
    started = time.monotonic()
    outcome = "success"
    try:
        async with asyncio.timeout(timeout), get_db_session():
            await callback()
    except TimeoutError:
        outcome = "timeout"
        raise
    except asyncio.CancelledError:
        outcome = "cancelled"
        raise
    except Exception:
        outcome = "error"
        raise
    finally:
        labels = {"job": name, "outcome": outcome}
        _periodic_duration.record(time.monotonic() - started, labels)
        _periodic_outcomes.add(1, labels)


def _periodic_done(name: str, work: asyncio.Task[None]) -> None:
    _periodic_running.pop(name, None)
    try:
        work.result()
    except asyncio.CancelledError:
        pass
    except Exception:
        logger.exception("Work scheduler maintenance job {} failed", name)
    # The next due time may have been ignored while this job was still running.
    # Recheck deadlines without falsely treating maintenance as new work item work.
    if _loop is not None and not _loop.is_closed() and _wake_event is not None:
        _loop.call_soon_threadsafe(_wake_event.set)


async def _wait_for_work(*, timeout: float = _RECONCILE_INTERVAL) -> None:
    event = _wake_event
    if event is None:
        await asyncio.sleep(timeout)
        return
    try:
        await asyncio.wait_for(event.wait(), timeout=timeout)
    except asyncio.TimeoutError:
        pass


async def _fill_slots() -> bool:
    await _recover_expired_leases()
    scheduled = False
    while len(_running) < _max_concurrency():
        next_work = await _next_work(set(_running), set(_running_agents.values()))
        if next_work is None:
            break
        work_id, status, priority, agent_id, lease_token = next_work
        _schedule_action(work_id, status, priority, agent_id, lease_token)
        scheduled = True
    return scheduled


def _max_concurrency() -> int:
    return max(1, int(runtime_settings.WORK_SCHEDULER_MAX_CONCURRENCY or 1))


def _schedule_action(
    work_id: UUID,
    status: WorkStatus,
    priority: int,
    agent_id: int,
    lease_token: UUID,
) -> None:
    logger.info(
        "Work scheduler: scheduling {} agent={} status={} priority={} running={}/{}",
        work_id,
        agent_id,
        status.value,
        priority,
        len(_running) + 1,
        _max_concurrency(),
    )
    work = asyncio.create_task(
        _run_claimed_action(work_id, status, lease_token),
        name=f"work-scheduler-{work_id}",
    )
    _running[work_id] = work
    _running_agents[work_id] = agent_id
    work.add_done_callback(lambda done, tid=work_id: _on_action_done(tid, done))


def _on_action_done(work_id: UUID, work: asyncio.Task[None]) -> None:
    _running.pop(work_id, None)
    _running_agents.pop(work_id, None)
    try:
        work.result()
    except asyncio.CancelledError:
        logger.warning("Work scheduler: action cancelled {}", work_id)
    except Exception:
        logger.exception("Work scheduler: action failed {}", work_id)
    wake()


async def run_once() -> bool:
    """Execute one scheduler action immediately, primarily for tests."""
    next_work = await _next_work(set(), set())
    if next_work is None:
        return False
    work_id, status, _priority, _agent_id, lease_token = next_work
    await _run_claimed_action(work_id, status, lease_token)
    return True


async def _run_claimed_action(
    work_id: UUID,
    status: WorkStatus,
    lease_token: UUID,
) -> None:
    """Execute an action under a lease with stall detection and durable finalization."""
    activity = asyncio.Event()
    _activity_events[work_id] = activity
    action = asyncio.create_task(
        _run_action(work_id, status), name=f"work-action-{work_id}"
    )
    heartbeat = asyncio.create_task(
        _heartbeat_lease(work_id, lease_token), name=f"work-lease-heartbeat-{work_id}"
    )
    stall_timeout_seconds = runtime_settings.WORK_ACTION_TIMEOUT_SECONDS
    try:
        while True:
            activity_wait = asyncio.create_task(
                activity.wait(), name=f"work-activity-{work_id}"
            )
            done, _pending = await asyncio.wait(
                {action, heartbeat, activity_wait},
                timeout=stall_timeout_seconds,
                return_when=asyncio.FIRST_COMPLETED,
            )
            if activity_wait not in done:
                activity_wait.cancel()
                await asyncio.gather(activity_wait, return_exceptions=True)
            if not done:
                raise TimeoutError
            # Durable cancellation wins a completion race so another worker's pause request
            # cannot be overwritten by late completion.
            if heartbeat in done:
                await heartbeat
            if action in done:
                await action
                break
            activity.clear()
    except LeaseLostError:
        action.cancel()
        await asyncio.gather(action, return_exceptions=True)
        await _release_cancelled_claim(work_id, lease_token)
        return
    except asyncio.CancelledError:
        action.cancel()
        await asyncio.gather(action, return_exceptions=True)
        await asyncio.shield(_release_cancelled_claim(work_id, lease_token))
        raise
    except StaleAgentRunError:
        # An amendment already routed the durable Work to its revised objective. Treat the
        # superseded worker like a cancellation: it must neither consume a retry nor publish
        # an error over the amended Work.
        action.cancel()
        await asyncio.gather(action, return_exceptions=True)
        await _release_cancelled_claim(work_id, lease_token)
        return
    except TimeoutError as exc:
        exceeded_action_deadline = not action.done()
        action.cancel()
        await asyncio.gather(action, return_exceptions=True)
        failure = (
            TimeoutError(
                "Work action made no durable progress for its configured deadline of "
                f"{stall_timeout_seconds:g} seconds."
            )
            if exceeded_action_deadline
            else exc
        )
        await _fail_claim(work_id, status, lease_token, failure)
    except Exception as exc:
        action.cancel()
        await asyncio.gather(action, return_exceptions=True)
        await _fail_claim(work_id, status, lease_token, exc)
    else:
        await _complete_claim(work_id, status, lease_token)
    finally:
        if _activity_events.get(work_id) is activity:
            _activity_events.pop(work_id, None)
        heartbeat.cancel()
        await asyncio.gather(heartbeat, return_exceptions=True)


async def _run_action(work_id: UUID, status: WorkStatus) -> None:
    action = scheduler_action(status)
    if action == WorkAction.DISPATCH:
        await _dispatch(work_id)
        return
    if action == WorkAction.EXECUTE:
        await _execute(work_id)
        return
    if action == WorkAction.ADVANCE_PLAN:
        await _plan(work_id)
        return


def _scheduled_background_clause() -> ColumnElement[bool]:
    return or_(Work.goal_id.is_not(None), Work.data["calendar_trigger_id"].as_string().is_not(None))


async def _next_work(
    running_ids: set[UUID], busy_agents: set[int]
) -> ClaimedWork | None:
    fairness_seconds = runtime_settings.WORK_SCHEDULER_FAIRNESS_SECONDS
    if not fairness_seconds:
        fast_work = await _next_fast_path(running_ids, busy_agents)
        if fast_work is not None:
            return fast_work

    async with get_db_session() as db:
        now = datetime.now(timezone.utc)
        priority = case(
            (Work.updated_at < now - timedelta(seconds=fairness_seconds), -1),
            (Work.message_group_id.is_not(None), 0),
            (Work.message_platform.is_not(None), 0),
            (Work.requester_agent_id.is_not(None), 1),
            else_=2,
        )
        if not fairness_seconds:
            priority = case(
                (Work.message_group_id.is_not(None), 0),
                (Work.message_platform.is_not(None), 0),
                (Work.requester_agent_id.is_not(None), 1),
                else_=2,
            )
        # Scheduled work remains background work regardless of a result-delivery
        # channel, agent requester or age-based promotion.
        priority = case(
            (_scheduled_background_clause(), 2),
            else_=priority,
        )
        blocked_agents: set[int] = set()
        capacity = _max_concurrency()
        interactive_only = capacity > 1 and len(running_ids) >= capacity - 1
        while True:
            query = (
                select(
                    Work.id,
                    Work.status,
                    Work.agent_id,
                    priority.label("scheduler_priority"),
                )
                .where(
                    Work.status.in_(
                        (
                            WorkStatus.CREATE,
                            WorkStatus.DISPATCH,
                            WorkStatus.PLAN,
                        )
                    )
                )
                .where(Work.paused.is_(False))
                .where(Work.data.contains({"workflow_operation": True}).is_not(True))
                .where(Work.agent_id.is_not(None))
                .where(Work.lease_owner.is_distinct_from(NATIVE_TEXT_LEASE_OWNER))
                .where(or_(Work.lease_token.is_(None), Work.lease_expires_at <= now))
                .where(or_(Work.next_attempt_at.is_(None), Work.next_attempt_at <= now))
                .order_by(priority.asc(), Work.updated_at.asc(), Work.created_at.asc())
                .limit(1)
                .with_for_update(skip_locked=True)
            )
            if interactive_only:
                query = query.where(priority < 2)
            if running_ids:
                query = query.where(Work.id.not_in(list(running_ids)))
            if blocked_agents:
                query = query.where(Work.agent_id.not_in(list(blocked_agents)))
            row = (await db.execute(Work.histo_filter(query))).first()
            if row is None:
                return None
            work_id, status, agent_id, scheduler_priority = row
            claimed = await _claim_locked_work(
                db,
                work_id=work_id,
                status=status,
                agent_id=int(agent_id),
                priority=int(scheduler_priority),
                now=now,
            )
            if claimed is not None:
                return claimed
            # A capped or concurrently locked agent must not hide runnable work owned by
            # another agent later in the queue.
            blocked_agents.add(int(agent_id))


async def _next_fast_path(
    running_ids: set[UUID], busy_agents: set[int]
) -> ClaimedWork | None:
    del busy_agents
    deferred: list[UUID] = []  # Fast work_items to requeue while their agent is busy.
    result: ClaimedWork | None = None
    while _fast_path:
        work_id = _fast_path.popleft()
        _fast_path_ids.discard(work_id)
        if work_id in running_ids:
            continue
        async with get_db_session() as db:
            query = (
                select(Work.id, Work.status, Work.agent_id)
                .where(Work.id == work_id)
                .where(~_scheduled_background_clause())
                .where(
                    Work.status.in_(
                        (
                            WorkStatus.CREATE,
                            WorkStatus.DISPATCH,
                            WorkStatus.PLAN,
                        )
                    )
                )
                .where(Work.paused.is_(False))
                .where(Work.agent_id.is_not(None))
                .where(Work.lease_owner.is_distinct_from(NATIVE_TEXT_LEASE_OWNER))
                .limit(1)
            )
            row = (await db.execute(Work.histo_filter(query))).first()
        if row is None:
            continue
        fast_work_id, _status, _agent_id = row
        claimed = await _claim_specific(fast_work_id, priority=-1)
        if claimed is None:
            deferred.append(fast_work_id)
            continue
        result = claimed
        break
    for tid in reversed(deferred):  # Restore at the head while preserving order.
        _fast_path.appendleft(tid)
        _fast_path_ids.add(tid)
    return result


async def _claim_specific(work_id: UUID, *, priority: int) -> ClaimedWork | None:
    async with get_db_session() as db:
        now = datetime.now(timezone.utc)
        query = (
            select(Work.id, Work.status, Work.agent_id)
            .where(Work.id == work_id)
            .where(
                Work.status.in_(
                    (
                        WorkStatus.CREATE,
                        WorkStatus.DISPATCH,
                        WorkStatus.PLAN,
                    )
                )
            )
            .where(Work.paused.is_(False))
            .where(Work.data.contains({"workflow_operation": True}).is_not(True))
            .where(Work.agent_id.is_not(None))
            .where(Work.lease_owner.is_distinct_from(NATIVE_TEXT_LEASE_OWNER))
            .where(or_(Work.lease_token.is_(None), Work.lease_expires_at <= now))
            .where(or_(Work.next_attempt_at.is_(None), Work.next_attempt_at <= now))
            .limit(1)
            .with_for_update(skip_locked=True)
        )
        row = (await db.execute(Work.histo_filter(query))).first()
        if row is None:
            return None
        claimed_id, status, agent_id = row
        return await _claim_locked_work(
            db,
            work_id=claimed_id,
            status=status,
            agent_id=int(agent_id),
            priority=priority,
            now=now,
        )


async def _claim_locked_work(
    db: AsyncSession,
    *,
    work_id: UUID,
    status: WorkStatus,
    agent_id: int,
    priority: int,
    now: datetime,
) -> ClaimedWork | None:
    """Claim a locked row after enforcing the selected Harness limit."""
    if not await try_lock_agent(db, agent_id):
        return None

    from app.agent import max_parallel_work_items_for_agent

    max_parallel_work_items = await max_parallel_work_items_for_agent(agent_id)
    if max_parallel_work_items is not None:
        active_claims = int(
            await db.scalar(
                select(func.count(Work.id)).where(
                    Work.id != work_id,
                    Work.agent_id == agent_id,
                    Work.lease_token.is_not(None),
                    or_(
                        Work.lease_expires_at.is_(None),
                        Work.lease_expires_at > now,
                    ),
                )
            )
            or 0
        )
        if active_claims >= max_parallel_work_items:
            return None

    work = await db.get(Work, work_id)
    if work is None or work.lease_owner == NATIVE_TEXT_LEASE_OWNER:
        return None
    from .replacement import replacement_pending
    if replacement_pending(work):
        return None
    if work.goal_id is not None or any((work.data or {}).get(key) for key in ("calendar_trigger_id", "process_run_id")):
        from app.llm import automatic_budget_blocked

        if await automatic_budget_blocked(work_id=work_id):
            return None
    from .budget import admit

    if not await admit(db, work, now, agent_id=agent_id):
        await db.flush()
        return None
    claimed_at = datetime.now(timezone.utc)
    if work.attempt_count == 0:
        timing = startup_timing(work.id, work.label, (work.data or {}).get(STARTUP_TIMING_DATA_KEY), claimed_at, work.lifecycle_timing)
        for metric, duration in (
            (_queue_wait, timing.queue_wait_upper_bound_seconds),
            (_preparation_duration, timing.preparation_seconds),
            (_admission_duration, timing.admission_seconds),
        ):
            if duration is not None:
                metric.record(duration, {"phase": status.value})
    token = uuid4()
    work.attempt_count += 1
    work.lease_token = token
    work.lease_owner = _WORKER_ID
    work.lease_expires_at = now + timedelta(seconds=runtime_settings.WORK_SCHEDULER_LEASE_SECONDS)
    work.next_attempt_at = None
    work.cancel_requested = False
    db.add(
        WorkAttempt(
            work_id=work.id,
            attempt_number=work.attempt_count,
            phase=status.value,
            started_at=claimed_at,
            status=WorkAttemptStatus.CLAIMED.value,
            worker_id=_WORKER_ID,
            lease_token=token,
            data={"base_cost": float(work.cost or 0.0), "priority": priority,
                  CLAIMED_AT_DATA_KEY: claimed_at.isoformat()},
        )
    )
    await db.flush()
    return work.id, status, priority, agent_id, token


async def claim_inline_execution(work_id: UUID) -> UUID:
    """Atomically reserve a paused work for an interactive in-process caller.

    Voice and other latency-sensitive entry points execute their work immediately
    instead of asking the scheduler to start it. They still need a durable lease:
    otherwise orphan recovery sees the transient ``EXEC`` phase and races the live
    driver. The work item is unpaused and claimed in one transaction, so no scheduler
    worker can observe an unclaimed runnable row in between.
    """
    from app.work import work_service

    db = get_db()
    now = datetime.now(timezone.utc)
    work = await db.scalar(
        select(Work).where(Work.id == work_id).with_for_update()
        .execution_options(populate_existing=True)
    )
    if work is None:
        raise InlineClaimUnavailable(f"Work {work_id} no longer exists.")
    if work.lease_owner == NATIVE_TEXT_LEASE_OWNER:
        raise InlineClaimUnavailable(f"Work {work_id} is already leased.")
    if work.status != WorkStatus.DISPATCH:
        raise InlineClaimUnavailable(
            f"Work {work_id} is in {work.status.value}, expected DISPATCH."
        )
    if work.agent_id is None:
        raise InlineClaimUnavailable(f"Work {work_id} has no assigned agent.")
    if work.lease_token is not None and (
        work.lease_expires_at is None or work.lease_expires_at > now
    ):
        raise InlineClaimUnavailable(f"Work {work_id} is already leased.")

    claimed = await _claim_locked_work(
        db,
        work_id=work.id,
        status=work.status,
        agent_id=int(work.agent_id),
        priority=0,
        now=now,
    )
    if claimed is None:
        raise InlineClaimUnavailable(
            f"Agent {work.agent_id} is already executing another work item."
        )
    work_service.clear_pauses(work)
    await db.commit()
    return claimed[4]


async def maintain_inline_execution(work_id: UUID, lease_token: UUID) -> None:
    """Renew an interactive claim until its caller cancels this coroutine."""
    await _heartbeat_lease(work_id, lease_token)


async def finish_inline_execution(
    work_id: UUID,
    lease_token: UUID,
    *,
    error: str | None = None,
    cancelled: bool = False,
) -> None:
    """Finish an interactive claim without scheduling a delayed replay.

    A spoken turn is no longer useful if its caller interrupted it or its provider
    failed. The durable work and attempt retain that outcome, but unlike a normal
    background action the scheduler must never replay the utterance later.
    """
    from app.work import work_service

    async with get_db_session() as db:
        work = await db.scalar(
            select(Work).where(Work.id == work_id).with_for_update()
        )
        if work is None or work.lease_token != lease_token:
            return

        attempt = await _attempt_for_token(db, lease_token)
        failure = (error or "").strip()[:4000]
        if work.status not in (WorkStatus.SUCCESS, WorkStatus.ERROR) and (
            cancelled or failure
        ):
            transition(
                work,
                WorkEvent.CANCEL if cancelled else WorkEvent.FAIL,
            )
            work_service.clear_pauses(work)
        if failure:
            work.last_error = failure
            work.feedback = failure
            work.consecutive_failures += 1

        if attempt is not None:
            if cancelled:
                attempt.status = WorkAttemptStatus.CANCELLED.value
            elif failure or work.status == WorkStatus.ERROR:
                attempt.status = WorkAttemptStatus.ERROR.value
            else:
                attempt.status = WorkAttemptStatus.SUCCESS.value
            attempt.finished_at = datetime.now(timezone.utc)
            attempt.retryable = False
            attempt.error = failure or None
            attempt.data = {**(attempt.data or {}), "inline_execution": True}
            base_cost = float((attempt.data or {}).get("base_cost", 0.0) or 0.0)
            attempt.cost = max(0.0, float(work.cost or 0.0) - base_cost)

        work.next_attempt_at = None
        _clear_lease(work)


def _clear_lease(work: Work) -> None:
    work.lease_token = None
    work.lease_owner = None
    work.lease_expires_at = None
    work.cancel_requested = False


async def _attempt_for_token(db: AsyncSession, lease_token: UUID) -> WorkAttempt | None:
    return await db.scalar(
        select(WorkAttempt).where(WorkAttempt.lease_token == lease_token).limit(1)
    )


async def _heartbeat_lease(work_id: UUID, lease_token: UUID) -> None:
    interval = max(5.0, runtime_settings.WORK_SCHEDULER_LEASE_SECONDS / 6)
    while True:
        await asyncio.sleep(interval)
        async with get_db_session():
            if not await _renew_lease(work_id, lease_token):
                raise LeaseLostError(f"Lease lost or cancellation requested for {work_id}")
            from .call_recovery import deliver_recovery

            await deliver_recovery(work_id, lease_token)


async def _renew_lease(work_id: UUID, lease_token: UUID) -> bool:
    """Renew a live owner without changing the Work's definition or JSON state."""
    now = datetime.now(timezone.utc)
    renewed = await get_db().scalar(
        update(Work).where(
            Work.id == work_id,
            Work.lease_token == lease_token,
            Work.lease_expires_at > now,
            Work.deleted_at.is_(None),
            Work.paused.is_(False),
            Work.cancel_requested.is_(False),
        ).values(lease_expires_at=now + timedelta(seconds=runtime_settings.WORK_SCHEDULER_LEASE_SECONDS))
        .returning(Work.id)
    )
    return renewed is not None


def _finalize_claim_outcome(work: Work, attempt: WorkAttempt | None) -> None:
    """Close a claim whose durable work outcome is already authoritative."""
    from app.work import work_service

    waiting_children = work.paused and (
        work_service.is_paused_for(work, work_service.PAUSE_AWAIT)
        or work_service.is_paused_for(work, work_service.PAUSE_CHILD)
    )
    if attempt is not None:
        if work.status == WorkStatus.ERROR:
            attempt.status = WorkAttemptStatus.ERROR.value
            # A failed run that terminates without raising carries its error only
            # in the execution result; surface it for the attempt log and the UI.
            failed_result = work.get_execution_result()
            if failed_result is not None and not failed_result.success:
                failure = failed_result.failure
                error = (failure.message if failure is not None else failed_result.result).strip()[:4000]
                if error:
                    attempt.error = error
                    work.last_error = error
                if failure is not None:
                    attempt.data = {**(attempt.data or {}), "harness_failure": failure.model_dump(mode="json")}
                    work.feedback = error or work.feedback
        elif work_service.is_paused_for(work, work_service.PAUSE_APPROVAL):
            attempt.status = WorkAttemptStatus.WAITING_APPROVAL.value
            attempt.data = {**(attempt.data or {}), "pause_reasons": work_service.pause_reasons(work)}
        elif waiting_children:
            attempt.status = WorkAttemptStatus.WAITING_CHILDREN.value
            attempt.data = {
                **(attempt.data or {}),
                "pause_reasons": work_service.pause_reasons(work),
            }
            partial_result = work.get_execution_result()
            if (partial_result is not None and not partial_result.success
                    and partial_result.disposition != "waiting_for_children"):
                attempt.error = (
                    partial_result.result.strip()
                    or _work_message(work, "interrupted_after_children")
                )[:4000]
                attempt.data = {
                    **(attempt.data or {}),
                    "partial_execution_failure": True,
                }
        else:
            attempt.status = WorkAttemptStatus.SUCCESS.value
        attempt.finished_at = datetime.now(timezone.utc)
        base_cost = float((attempt.data or {}).get("base_cost", 0.0) or 0.0)
        attempt.cost = max(0.0, float(work.cost or 0.0) - base_cost)
    work.consecutive_failures = 0
    work.next_attempt_at = None
    if work.status != WorkStatus.ERROR:
        work.last_error = None
    _clear_lease(work)


async def _complete_claim(
    work_id: UUID,
    phase: WorkStatus,
    lease_token: UUID,
) -> None:
    """Finish an attempt as successful, waiting for children, failed, or retryable."""
    from app.agent import HarnessExecutionError

    outcome_error: Exception | None = None
    terminal_failure = False
    async with get_db_session() as db:
        work = await db.scalar(
            select(Work).where(Work.id == work_id).with_for_update(skip_locked=True)
        )
        if work is None or work.lease_token != lease_token:
            return
        if work.status == WorkStatus.ERROR and _retry_is_safe(work, phase):
            result = work.get_execution_result()
            failure = result.failure if result is not None else None
            outcome_error = (
                HarnessExecutionError(failure) if failure is not None
                else RuntimeError(work.feedback or _work_message(work, "action_failed"))
            )
        else:
            attempt = await _attempt_for_token(db, lease_token)
            _finalize_claim_outcome(work, attempt)
            terminal_failure = work.status == WorkStatus.ERROR
    if outcome_error is not None:
        await _fail_claim(work_id, phase, lease_token, outcome_error)
    elif terminal_failure:
        await _resume_after_terminal_failure(work_id)


def _retry_is_safe(work: Work, phase: WorkStatus) -> bool:
    """Prevent automatic replay after an attempt has already produced tool effects."""
    # The workflow engine owns this receipt. Never dispatch its non-agent
    # context through the Harness or replay an ambiguous Tool effect.
    if (work.data or {}).get("workflow_operation"):
        return False
    result = work.get_execution_result()
    if result is not None and result.failure is not None and result.failure.retry == "never":
        # Domain failures can be final before entering the execution phase, too.
        return False
    if phase == WorkStatus.PLAN and work.get_execution_result() is not None:
        # The planner already aggregated a terminal outcome, such as a failed child. Replaying
        # ``advance`` would only repeat the same abort.
        return False
    if phase != WorkStatus.DISPATCH:
        return True
    receipt = (work.data or {}).get("_delivery_receipt")
    if isinstance(receipt, dict) and cast(dict[str, Any], receipt).get("status") == "started":
        return False
    from app.agent import has_resumable_run_checkpoint

    result = work.get_execution_result()
    if result is not None and result.failure is not None:
        if result.failure.retry == "reconcile" and not has_resumable_run_checkpoint(work):
            return False

    if (work.data or {}).get("_agent_run_checkpoint") is not None:
        # A write-ahead effect may exist before tools_used or any result was saved.
        # Never let a blank result or a corrective guard bypass its recovery policy.
        return has_resumable_run_checkpoint(work)
    if (work.data or {}).get("_agent_run_identity") is not None:
        # Admission was persisted before entering the driver. A crashed worker may
        # have sent a remote mutation without receiving any result or tool event.
        # No recovery contract means no automatic replay, including on lease expiry.
        return False
    result = work.get_execution_result()
    if result is None or not any(
        name not in _RETRY_TRACE_ONLY_TOOLS for name in result.tools_used
    ):
        return True
    return has_resumable_run_checkpoint(work)


async def _release_cancelled_claim(work_id: UUID, lease_token: UUID) -> None:
    async with get_db_session() as db:
        work = await db.scalar(
            select(Work).where(Work.id == work_id).with_for_update()
        )
        if work is None or work.lease_token != lease_token:
            return
        attempt = await _attempt_for_token(db, lease_token)
        if attempt is not None:
            attempt.status = WorkAttemptStatus.CANCELLED.value
            attempt.finished_at = datetime.now(timezone.utc)
            attempt.data = {**(attempt.data or {}), "local_execution_stopped": True}
        # Worker cancellation or reload must never leave the transient EXEC phase behind.
        if work.status == WorkStatus.EXEC:
            transition(work, WorkEvent.INTERRUPT_EXECUTION)
            transition(work, WorkEvent.ROUTE_TO_EXECUTION)
        _clear_lease(work)
        work.next_attempt_at = None
    if not work.paused and work.status in (
        WorkStatus.CREATE,
        WorkStatus.DISPATCH,
        WorkStatus.PLAN,
    ):
        wake(work.id)


async def _fail_claim(
    work_id: UUID,
    phase: WorkStatus,
    lease_token: UUID,
    exc: BaseException,
) -> None:
    """Persist a failure and schedule a bounded retry, or terminate the work item as ERROR."""
    from app.work import work_service
    from app.agent.contracts import ExecutionResult
    from app.agent import HarnessExecutionError, classify_execution_error

    raw_error = f"{type(exc).__name__}: {exc}".strip()
    error = raw_error[:4000]
    retry_delay: float | None = None
    terminal = False
    async with get_db_session() as db:
        work = await db.scalar(
            select(Work).where(Work.id == work_id).with_for_update(skip_locked=True)
        )
        if (
            work is None
            or work.lease_token != lease_token
            or work.lease_owner == NATIVE_TEXT_LEASE_OWNER
        ):
            return
        attempt = await _attempt_for_token(db, lease_token)
        if attempt is not None and attempt.worker_id == NATIVE_TEXT_LEASE_OWNER:
            return
        if work.status == WorkStatus.SUCCESS:
            # The action committed its terminal result but the worker stopped before
            # finalizing the attempt. SUCCESS is immutable: recover the stale claim as
            # completed instead of trying the invalid SUCCESS -> ERROR transition.
            logger.warning(
                "Work scheduler: finalizing expired claim for successful work {}",
                work.id,
            )
            _finalize_claim_outcome(work, attempt)
            return
        work.consecutive_failures += 1
        safe_to_retry = _retry_is_safe(work, phase)
        if isinstance(exc, HarnessExecutionError) and exc.failure.retry == "reconcile":
            from app.agent import has_resumable_run_checkpoint

            safe_to_retry = safe_to_retry and has_resumable_run_checkpoint(work)
        max_attempts, retry_policy_delay, network_failure = _retry_policy(
            error, work.consecutive_failures
        )
        can_retry = (
            not isinstance(exc, ReasoningDegenerationError)
            and (not isinstance(exc, HarnessExecutionError) or exc.failure.retry != "never")
            and safe_to_retry
            and work.consecutive_failures < max_attempts
            and not work_service.is_held_by_user(work)
        )
        failure = classify_execution_error(exc)
        if attempt is not None:
            attempt.status = (
                WorkAttemptStatus.RETRY.value
                if can_retry
                else WorkAttemptStatus.ERROR.value
            )
            attempt.retryable = can_retry
            attempt.error = error
            attempt.finished_at = datetime.now(timezone.utc)
            attempt_data = {
                **(attempt.data or {}),
                "network_failure": network_failure,
                "harness_failure": failure.model_dump(mode="json"),
            }
            if isinstance(exc, ReasoningDegenerationError):
                attempt_data["reasoning_degeneration"] = True
            attempt.data = attempt_data
            base_cost = float((attempt.data or {}).get("base_cost", 0.0) or 0.0)
            attempt.cost = max(0.0, float(work.cost or 0.0) - base_cost)

        work.last_error = error
        _clear_lease(work)
        if can_retry:
            if work.status == WorkStatus.ERROR:
                if phase == WorkStatus.CREATE:
                    transition(work, WorkEvent.RETRY_ROUTING)
                else:
                    transition(work, WorkEvent.RETRY)
                    if phase == WorkStatus.PLAN:
                        transition(work, WorkEvent.ROUTE_TO_PLAN)
                    else:
                        transition(work, WorkEvent.ROUTE_TO_EXECUTION)
            elif work.status == WorkStatus.EXEC:
                transition(work, WorkEvent.INTERRUPT_EXECUTION)
                transition(work, WorkEvent.ROUTE_TO_EXECUTION)
            delay = retry_policy_delay
            retry_delay = delay
            work.next_attempt_at = datetime.now(timezone.utc) + timedelta(seconds=delay)
            logger.warning(
                "Work scheduler: attempt {} failed for {}; retry{} in {:.1f}s: {}",
                work.consecutive_failures,
                work.id,
                " (network)" if network_failure else "",
                delay,
                error,
            )
        else:
            terminal = True
            if work.status != WorkStatus.ERROR:
                transition(work, WorkEvent.FAIL)
            work.next_attempt_at = None
            failure_feedback = _work_message(
                work,
                "failed_after_attempts",
                count=work.consecutive_failures,
                error=error,
            )
            work.feedback = failure_feedback
            work_service.clear_pauses(work)
            execution_result = work.get_execution_result()
            if execution_result is None:
                execution_result = ExecutionResult(
                    prompt=work.objective or "",
                    result=failure_feedback,
                    success=False,
                    cost=0.0,
                    failure=exc.failure if isinstance(exc, HarnessExecutionError) else None,
                )
            else:
                execution_result.success = False
                if execution_result.failure is not None or isinstance(exc, HarnessExecutionError):
                    execution_result.failure = failure
                if not execution_result.result.strip():
                    execution_result.result = failure_feedback
            work.set_execution_result(execution_result)
        await work_service.save(work)

    if retry_delay is not None:
        wake(work_id, delay=retry_delay)
        return
    if terminal:
        await _resume_after_terminal_failure(work_id)


async def _recover_expired_leases() -> None:
    """Turn expired leases into retryable failures, including after restart."""
    from app.work import work_service

    global _last_lease_recovery
    now_mono = time.monotonic()
    if now_mono - _last_lease_recovery < _RECONCILE_INTERVAL:
        return
    _last_lease_recovery = now_mono
    now = datetime.now(timezone.utc)
    orphaned_exec_ids: list[UUID] = []
    unsafe_orphan_ids: list[UUID] = []
    async with get_db_session() as db:
        # Compatibility for work_items created before leases or interrupted during deployment: an
        # EXEC work without a lease cannot belong to a live worker.
        orphaned_exec = list(
            (
                await db.scalars(
                    select(Work)
                    .where(
                        Work.status == WorkStatus.EXEC,
                        Work.lease_token.is_(None),
                        Work.paused.is_(False),
                        Work.deleted_at.is_(None),
                        Work.lease_owner.is_distinct_from(NATIVE_TEXT_LEASE_OWNER),
                    )
                    .with_for_update(skip_locked=True)
                )
            ).all()
        )
        for work in orphaned_exec:
            if _retry_is_safe(work, WorkStatus.DISPATCH):
                transition(work, WorkEvent.RECOVER_EXECUTION)
                transition(work, WorkEvent.ROUTE_TO_EXECUTION)
                work.next_attempt_at = now
                work.last_error = _work_message(work, "orphan_recovered")
                orphaned_exec_ids.append(work.id)
                continue

            transition(work, WorkEvent.FAIL)
            work.next_attempt_at = None
            work.last_error = _work_message(work, "orphan_unsafe")
            work.feedback = work.last_error
            work_service.clear_pauses(work)
            unsafe_orphan_ids.append(work.id)

        rows = (
            await db.execute(
                select(Work.id, Work.lease_token, WorkAttempt.phase)
                .join(WorkAttempt, WorkAttempt.lease_token == Work.lease_token)
                .where(
                    Work.lease_token.is_not(None),
                    Work.lease_expires_at <= now,
                    Work.deleted_at.is_(None),
                    Work.lease_owner.is_distinct_from(NATIVE_TEXT_LEASE_OWNER),
                    WorkAttempt.worker_id.is_distinct_from(NATIVE_TEXT_LEASE_OWNER),
                )
            )
        ).all()
    for orphaned_id in orphaned_exec_ids:
        logger.warning("Work scheduler: recovering orphaned EXEC work {}", orphaned_id)
        wake(orphaned_id)
    for unsafe_orphan_id in unsafe_orphan_ids:
        logger.error(
            "Work scheduler: orphaned EXEC work {} not replayed after tool usage",
            unsafe_orphan_id,
        )
        await _resume_after_terminal_failure(unsafe_orphan_id)
    for work_id, lease_token, raw_phase in rows:
        if lease_token is None:
            continue
        try:
            phase = WorkStatus(str(raw_phase))
        except ValueError:
            phase = WorkStatus.DISPATCH
        await _fail_claim(
            work_id,
            phase,
            lease_token,
            TimeoutError("Scheduler lease expired before the action completed."),
        )


async def _resume_after_terminal_failure(work_id: UUID) -> None:
    """Wake workflows waiting for a work item that has become terminal."""
    from app.agent import handle_terminal_work
    from app.work import work_service
    from app.work.agent_adapter import as_agent_work

    async with get_db_session():
        failed = await work_service.get_by_id(work_id)
        if failed is None:
            return
        await handle_terminal_work(as_agent_work(failed))


def running_work_ids_for_agent(
    agent_id: int,
    *,
    exclude_work_id: UUID | None = None,
) -> list[UUID]:
    """Return in-memory actions currently running for an agent."""
    return [
        work_id for work_id, running_agent_id in _running_agents.items()
        if running_agent_id == agent_id and work_id != exclude_work_id
    ]


async def _run_authorized_workflow(work: Work) -> None:
    from app.agent import AgentScopeDeniedError, HarnessExecutionError, run_workflow_step
    from app.agent.contracts import HarnessFailure
    from app.work import work_service
    from app.work.agent_adapter import as_agent_work

    try:
        await work_service.require_peer_work_access(work)
    except AgentScopeDeniedError as exc:
        raise HarnessExecutionError(HarnessFailure(
            code="configuration", message=str(exc), retry="never", effects="none",
        )) from exc
    await run_workflow_step(as_agent_work(work))


async def _dispatch(work_id: UUID) -> None:
    from app.work import work_service

    logger.info("Work scheduler — dispatch {}", work_id)
    async with get_db_session():
        work = await work_service.get_by_id(work_id)
        if work is None or work.status != WorkStatus.CREATE or work.paused:
            return
        await _run_authorized_workflow(work)


async def _execute(work_id: UUID) -> None:
    from app.work import work_service

    logger.info("Work scheduler — execute {}", work_id)
    async with get_db_session():
        work = await work_service.get_by_id(work_id)
        if work is None or work.status not in {WorkStatus.DISPATCH} or work.paused:
            return
        await _run_authorized_workflow(work)


async def _plan(work_id: UUID) -> None:
    from app.work import work_service

    logger.info("Work scheduler — plan {}", work_id)
    async with get_db_session():
        work = await work_service.get_by_id(work_id)
        if work is None or work.status != WorkStatus.PLAN or work.paused:
            return
        await _run_authorized_workflow(work)


async def _reconcile_paused_parents() -> None:
    """Resume plan-suspended parents whose current child is already terminal.

    This lost-wake-up backstop is throttled and runs only while the scheduler is otherwise idle.
    """
    global _last_reconcile
    now = time.monotonic()
    if now - _last_reconcile < _RECONCILE_INTERVAL:
        return
    _last_reconcile = now

    from app.agent import reconcile_plan_parent, resume_expired_planner_clarifications
    from app.work import work_service
    from app.work.agent_adapter import as_agent_work, as_agent_work_items

    async with get_db_session() as db:
        query = select(Work.id).where(
            Work.paused.is_(True),
            Work.plan.is_not(None),
        )
        result = await db.execute(Work.histo_filter(query))
        parent_ids = [row[0] for row in result.all()]

    for parent_id in parent_ids:
        async with get_db_session():
            work = await work_service.get_by_id(parent_id)
            if (
                work is None
                or not work.plan
                or not work_service.is_paused_for(work, work_service.PAUSE_PLAN)
                or work_service.is_held_by_user(work)
            ):
                continue
            children = await work_service.get_children(parent_id)
            if await reconcile_plan_parent(
                as_agent_work(work),
                as_agent_work_items(children),
            ):
                logger.info("Work scheduler: reconciled and resumed parent {}", parent_id)
                wake(work.id)

    # Recover clarification questions and interaction handlers captured before a crash.
    async with get_db_session():
        await resume_expired_planner_clarifications()
        from app.messenger import interactions

        await interactions.retry_pending_interactions()

    # Collaboration backstops cover silent-peer timeouts and fan-in races. Both are idempotent.
    async with get_db_session():
        from app.work import collab

        await collab.resume_expired_awaits()
    async with get_db_session():
        from app.work import collab

        await collab.resume_completed_await_parents()
