"""Single sequential trigger for every opportunistic Dream mechanism."""

from __future__ import annotations

import asyncio
from datetime import datetime, timedelta, timezone

from loguru import logger

from app.agent import register_terminal_work_observer, unregister_terminal_work_observer
from app.llm import BudgetUnavailable, automatic_budget_blocked, llm_correlation_scope, llm_execution_scope
from core.database import get_db_session
from app.llm.facade import llm_call_accounting
from app.work import has_active_work
from app.voice import (
    has_active_voice_calls,
    register_voice_activity_listener,
    unregister_voice_activity_listener,
)
from core import websocket
from core.params import runtime_settings

from .contracts import (
    DreamClaim,
    DreamMechanism,
    DreamRuntimePhase,
    DreamRuntimeReason,
    DreamRuntimeSnapshot,
    DreamRuntimeStatus,
)
from .events import MONITORING_ROOM
from .monitoring_publisher import MonitoringPublisher
from .registry import mechanisms, register_default_mechanisms
from .service import (
    mark_failure,
    mark_success,
    add_application_cost,
    claim_execution_timeout,
    reconcile_expired_receipts,
    receipt_correlation_ref,
    release_interrupted,
    store_prepared,
)


_worker_work: asyncio.Task[None] | None = None
_runtime_update_work: asyncio.Task[None] | None = None
_runtime_update_pending = False
_publisher: MonitoringPublisher | None = None
_current_work: asyncio.Task[None] | None = None
_current_mechanism: str | None = None
_current_claim: DreamClaim | None = None
_last_cycle_at: datetime | None = None
_last_cycle_finished_at: datetime | None = None
_next_cycle_at: datetime | None = None
_state_changed_at: datetime | None = None
_cycle_count = 0
_last_error_type: str | None = None
_runtime_status: DreamRuntimeStatus = "stopped"
_runtime_phase: DreamRuntimePhase = "stopped"
_runtime_reason: DreamRuntimeReason = "not_started"
_wake_event: asyncio.Event | None = None
_worker_started_event: asyncio.Event | None = None
_stopping = False
_next_mechanism_index = 0
_MESSAGE_TOPIC_KEY = "topic.classify_message"
_WORK_TOPIC_KEY = "topic.classify_work"


def _ordered_mechanisms(
    registered: tuple[DreamMechanism, ...], start_index: int
) -> list[DreamMechanism]:
    """Rotate fairly while preserving Message Topic precedence over Work Topic."""

    if not registered:
        return []
    normalized_start = start_index % len(registered)
    ordered = list(registered[normalized_start:] + registered[:normalized_start])
    message_index = next(
        (index for index, item in enumerate(ordered) if item.key == _MESSAGE_TOPIC_KEY),
        None,
    )
    work_index = next(
        (index for index, item in enumerate(ordered) if item.key == _WORK_TOPIC_KEY),
        None,
    )
    if message_index is None or work_index is None or message_index < work_index:
        return ordered
    message_mechanism = ordered[message_index]
    ordered.remove(message_mechanism)
    work_index = next(
        index for index, item in enumerate(ordered) if item.key == _WORK_TOPIC_KEY
    )
    ordered.insert(work_index, message_mechanism)
    return ordered


def _set_runtime_state(
    *,
    status: DreamRuntimeStatus,
    phase: DreamRuntimePhase,
    reason: DreamRuntimeReason,
    next_cycle_at: datetime | None = None,
    last_error_type: str | None = None,
) -> None:
    """Publish a cheap, process-local snapshot for monitoring."""

    global _last_error_type, _next_cycle_at, _runtime_phase
    global _runtime_reason, _runtime_status, _state_changed_at
    changed = (
        status != _runtime_status
        or phase != _runtime_phase
        or reason != _runtime_reason
        or next_cycle_at != _next_cycle_at
        or last_error_type != _last_error_type
    )
    _runtime_status = status
    _runtime_phase = phase
    _runtime_reason = reason
    _next_cycle_at = next_cycle_at
    _last_error_type = last_error_type
    if changed:
        _state_changed_at = datetime.now(timezone.utc)
        if _publisher is not None:
            _publisher.changed()
        logger.debug(
            "Dream runtime state status={} phase={} reason={}",
            status,
            phase,
            reason,
        )
        # The synchronous snapshot remains current through every internal phase.
        # Clients only need invalidation at an externally useful state boundary.
        if phase in {"waiting", "faulted", "starting", "stopped", "applying"}:
            _schedule_runtime_update()


def _schedule_runtime_update() -> None:
    """Coalesce state invalidations; slow clients cannot grow a work item backlog."""

    global _runtime_update_work, _runtime_update_pending
    try:
        loop = asyncio.get_running_loop()
    except RuntimeError:
        return
    _runtime_update_pending = True
    if _runtime_update_work is None or _runtime_update_work.done():
        _runtime_update_work = loop.create_task(
            _emit_runtime_updates(), name="dream-runtime-websocket"
        )


async def _emit_runtime_updates() -> None:
    global _runtime_update_pending
    while _runtime_update_pending:
        _runtime_update_pending = False
        try:
            await websocket.emit("dream", "update", {"scope": "runtime"}, MONITORING_ROOM)
        except Exception:
            logger.exception("Dream runtime notification failed")


def _on_voice_activity(active: bool) -> None:
    """Preempt background inference synchronously when a call becomes active."""

    if active:
        _set_runtime_state(
            status="paused_voice",
            phase="waiting",
            reason="voice_active",
        )
        current = _current_work
        if current is not None and not current.done():
            current.cancel()
    elif _runtime_status == "paused_voice":
        # The loop may still be unwinding an interrupted operation. Do not keep
        # claiming Voice is active until its next successful cycle.
        _set_runtime_state(
            status="idle",
            phase="waiting",
            reason="checking_activity",
        )
    event = _wake_event
    if event is not None:
        event.set()


def _wake_after_work(_work: object) -> None:
    if _wake_event is not None:
        _wake_event.set()


async def run_cycle() -> int:
    """Run at most one operation, rotating fairly across mechanisms."""

    global _current_claim, _current_mechanism, _current_work, _cycle_count
    global _last_cycle_at, _last_cycle_finished_at, _next_mechanism_index
    _last_cycle_at = datetime.now(timezone.utc)
    _cycle_count += 1
    _set_runtime_state(
        status="idle",
        phase="checking",
        reason="checking_activity",
    )
    try:
        if not runtime_settings.DREAM_ENABLED:
            _set_runtime_state(
                status="disabled",
                phase="waiting",
                reason="disabled",
            )
            return 0
        if has_active_voice_calls():
            _set_runtime_state(
                status="paused_voice",
                phase="waiting",
                reason="voice_active",
            )
            return 0
        if await has_active_work():
            _set_runtime_state(
                status="paused_work_items",
                phase="waiting",
                reason="work_active",
            )
            return 0

        registered_mechanisms = mechanisms()
        mechanism_count = len(registered_mechanisms)
        start_index = (
            _next_mechanism_index % mechanism_count
            if mechanism_count
            else 0
        )
        ordered_mechanisms = _ordered_mechanisms(
            registered_mechanisms,
            start_index,
        )
        completed = 0
        available_mechanisms = 0
        for mechanism in ordered_mechanisms:
            if has_active_voice_calls():
                _set_runtime_state(
                    status="paused_voice",
                    phase="waiting",
                    reason="voice_active",
                )
                break
            if await has_active_work():
                _set_runtime_state(
                    status="paused_work_items",
                    phase="waiting",
                    reason="work_active",
                )
                break
            _current_mechanism = mechanism.key
            _set_runtime_state(
                status="idle",
                phase="checking",
                reason="checking_mechanism",
            )
            try:
                # Selection can await services before a receipt exists, outside
                # _run_claim's prepare/apply watchdog. Bound it as well.
                async with asyncio.timeout(_claim_timeout()):
                    if not await mechanism.is_available():
                        _current_mechanism = None
                        continue
                    available_mechanisms += 1
                    _set_runtime_state(
                        status="idle",
                        phase="claiming",
                        reason="claiming_subject",
                    )
                    claim = await mechanism.claim_one()
            except TimeoutError:
                logger.error(
                    "Dream selection timed out after {:.0f}s mechanism={} phase={}",
                    _claim_timeout(), mechanism.key, _runtime_phase,
                )
                _current_mechanism = None
                _next_mechanism_index = (
                    registered_mechanisms.index(mechanism) + 1
                ) % mechanism_count
                _set_runtime_state(
                    status="faulted",
                    phase="faulted",
                    reason="worker_error",
                    last_error_type="ClaimTimeout",
                )
                break
            if claim is None:
                _current_mechanism = None
                continue
            _next_mechanism_index = (
                registered_mechanisms.index(mechanism) + 1
            ) % mechanism_count
            _current_claim = claim
            _current_work = asyncio.create_task(
                _run_claim(mechanism, claim),
                name=f"dream:{mechanism.key}:{claim.subject_id}",
            )
            try:
                await _current_work
            finally:
                _current_work = None
                _current_mechanism = None
                _current_claim = None
            completed += 1
            break

        if _runtime_status not in ("paused_voice", "paused_work_items", "faulted"):
            if completed:
                _set_runtime_state(
                    status="idle",
                    phase="waiting",
                    reason="cycle_completed",
                )
            elif available_mechanisms:
                _set_runtime_state(
                    status="idle",
                    phase="waiting",
                    reason="no_eligible_subject",
                )
            else:
                _set_runtime_state(
                    status="unavailable",
                    phase="waiting",
                    reason="mechanism_unavailable",
                )
        return completed
    finally:
        _last_cycle_finished_at = datetime.now(timezone.utc)


def _claim_timeout() -> float:
    """Claim execution budget clamped below the lease so the lease cannot
    expire while a healthy claim is still applying in another worker."""

    return claim_execution_timeout()


async def _run_claim(mechanism: DreamMechanism, claim: DreamClaim) -> None:
    phase: str = "preparing"
    try:
        async with get_db_session():
            exhausted = await automatic_budget_blocked(source_kind=claim.subject_kind, source_id=claim.subject_id)
        if exhausted:
            await release_interrupted(claim, "Inference budget exhausted.", delay_seconds=60)
            return
        payload = claim.prepared_payload
        if payload is None or payload.get("_dream_stage") == "evidence":
            _set_runtime_state(
                status="running",
                phase="preparing",
                reason="preparing_subject",
            )
            async with asyncio.timeout(_claim_timeout()):
                with llm_correlation_scope(receipt_correlation_ref(claim.receipt_id)):
                    with llm_execution_scope(
                        source_kind=claim.subject_kind,
                        source_id=claim.subject_id,
                        messenger_origin=claim.subject_kind in {"message", "conversation_round"},
                    ):
                        prepared = await mechanism.prepare(claim)
                payload = prepared.payload
                await store_prepared(claim, payload, cost=prepared.cost)
        if has_active_voice_calls():
            await release_interrupted(claim, "Interrupted by active Voice conversation.")
            return
        _set_runtime_state(
            status="running",
            phase="applying",
            reason="applying_subject",
        )
        phase = "applying"
        async with asyncio.timeout(_claim_timeout()):
            with (
                llm_call_accounting() as accounting,
                llm_correlation_scope(receipt_correlation_ref(claim.receipt_id)),
                llm_execution_scope(
                    source_kind=claim.subject_kind,
                    source_id=claim.subject_id,
                    messenger_origin=claim.subject_kind in {"message", "conversation_round"},
                ),
            ):
                try:
                    result_count = await mechanism.apply(claim, payload)
                finally:
                    await add_application_cost(claim, accounting.cost)
            await mark_success(claim, result_count=result_count)
        if mechanism.key == "memory.maintain_findings" and result_count == 0:
            # Scanning an unchanged item cannot affect graph membership. During
            # reindexing, these no-ops otherwise each trigger a global vector scan.
            return
        try:
            from app.memory.automation import enqueue_dream_link_reconciliation

            await enqueue_dream_link_reconciliation(
                mechanism_key=mechanism.key,
                subject_kind=claim.subject_kind,
                subject_id=claim.subject_id,
                payload=payload,
            )
        except Exception:
            # The daily Memory sweep repairs a missed notification. A link job
            # must never turn an already-applied Dream effect into a failure.
            logger.exception(
                "Could not enqueue post-Dream memory-link reconciliation "
                "mechanism={} subject={}:{}",
                mechanism.key,
                claim.subject_kind,
                claim.subject_id,
            )
    except asyncio.CancelledError:
        await asyncio.shield(
            release_interrupted(claim, "Preempted by foreground activity.")
        )
        if _stopping:
            raise
    except TimeoutError:
        # A claim phase ran past its hard budget on an unbounded await.
        # Fail the receipt instead of wedging the single sequential worker.
        _set_runtime_state(
            status="faulted",
            phase="faulted",
            reason="worker_error",
            last_error_type="ClaimTimeout",
        )
        logger.error(
            "Dream claim timed out after {:.0f}s mechanism={} phase={} subject={}:{} receipt={}",
            _claim_timeout(),
            mechanism.key,
            phase,
            claim.subject_kind,
            claim.subject_id,
            claim.receipt_id,
        )
        try:
            # Shielded: if the failure transition itself hangs (e.g. a held
            # row lock), detach it and keep cycling. An unreleased running
            # receipt is reclaimed through its lease expiry.
            await asyncio.wait_for(
                asyncio.shield(
                    mark_failure(claim, TimeoutError("Dream claim timed out."))
                ),
                timeout=_claim_timeout(),
            )
        except Exception:
            logger.exception(
                "Dream claim timeout recovery failed mechanism={} subject={}:{} receipt={}",
                mechanism.key,
                claim.subject_kind,
                claim.subject_id,
                claim.receipt_id,
            )
    except BudgetUnavailable as exc:
        await release_interrupted(claim, str(exc), delay_seconds=60)
    except Exception as exc:
        _set_runtime_state(
            status="faulted",
            phase="faulted",
            reason="worker_error",
            last_error_type=type(exc).__name__,
        )
        logger.exception(
            "Dream mechanism failed mechanism={} subject={}:{}",
            mechanism.key,
            claim.subject_kind,
            claim.subject_id,
        )
        await mark_failure(claim, exc)


async def _worker() -> None:
    global _last_cycle_finished_at
    started = _worker_started_event
    if started is not None:
        started.set()
    empty_cycles = 0
    try:
        while True:
            try:
                if _wake_event is not None:
                    _wake_event.clear()
                completed = await run_cycle()
                if completed or _runtime_reason not in ("no_eligible_subject", "mechanism_unavailable"):
                    empty_cycles = 0
                    await _wait_for_next_cycle(full_operation_delay=completed > 0)
                else:
                    base = runtime_settings.DREAM_POLL_SECONDS
                    # Preserve the configured delay after actual work. Empty scans
                    # back off to at most 15s (or the administrator's longer base).
                    delay = min(base * 2 ** empty_cycles, max(base, 15.0))
                    empty_cycles = min(4, empty_cycles + 1)
                    await _wait_for_next_cycle(full_operation_delay=False, delay=delay)
            except asyncio.CancelledError:
                raise
            except Exception as exc:
                _last_cycle_finished_at = datetime.now(timezone.utc)
                _set_runtime_state(
                    status="faulted",
                    phase="faulted",
                    reason="worker_error",
                    last_error_type=type(exc).__name__,
                )
                logger.exception("Dream scheduler iteration failed")
                await _wait_for_next_cycle(full_operation_delay=False)
    finally:
        if not _stopping:
            _set_runtime_state(
                status="stopped",
                phase="stopped",
                reason="not_started",
            )


async def _wait_for_next_cycle(*, full_operation_delay: bool, delay: float | None = None) -> None:
    interval = runtime_settings.DREAM_POLL_SECONDS if delay is None else delay
    deadline = datetime.now(timezone.utc) + timedelta(seconds=interval)
    _set_runtime_state(
        status=_runtime_status,
        phase="waiting",
        reason=_runtime_reason,
        next_cycle_at=deadline,
        last_error_type=_last_error_type,
    )
    if full_operation_delay:
        await asyncio.sleep(interval)
        return
    event = _wake_event
    if event is None:
        await asyncio.sleep(interval)
        return
    try:
        await asyncio.wait_for(
            event.wait(),
            timeout=interval,
        )
    except asyncio.TimeoutError:
        pass


async def start() -> None:
    global _publisher
    global _worker_started_event, _worker_work, _wake_event, _stopping
    if _worker_work is not None and not _worker_work.done():
        return
    register_default_mechanisms()
    await reconcile_expired_receipts()
    _stopping = False
    _wake_event = asyncio.Event()
    _worker_started_event = asyncio.Event()
    _set_runtime_state(
        status="starting",
        phase="starting",
        reason="startup",
    )
    register_voice_activity_listener(_on_voice_activity)
    register_terminal_work_observer("dream-wakeup", _wake_after_work)
    _worker_work = asyncio.create_task(_worker(), name="dream-scheduler")
    try:
        await asyncio.wait_for(_worker_started_event.wait(), timeout=1.0)
    except TimeoutError:
        unregister_terminal_work_observer("dream-wakeup")
        unregister_voice_activity_listener(_on_voice_activity)
        _worker_work.cancel()
        await asyncio.gather(_worker_work, return_exceptions=True)
        _worker_work = None
        _set_runtime_state(
            status="faulted",
            phase="faulted",
            reason="worker_error",
            last_error_type="StartupTimeout",
        )
        raise RuntimeError("Dream worker did not start within one second.")
    if _publisher is not None:
        await _publisher.stop()
    _publisher = MonitoringPublisher(runtime_snapshot)
    _publisher.start()
    logger.info("Dream scheduler started mechanisms={}", len(mechanisms()))
    from .live_topics import start as start_live_topics

    start_live_topics()


async def stop() -> None:
    global _publisher
    global _worker_started_event, _worker_work, _current_work, _wake_event, _stopping
    global _runtime_update_work, _runtime_update_pending
    _stopping = True
    from .live_topics import stop as stop_live_topics

    await stop_live_topics()
    _set_runtime_state(
        status="stopped",
        phase="stopped",
        reason="stopping",
    )
    unregister_voice_activity_listener(_on_voice_activity)
    unregister_terminal_work_observer("dream-wakeup")
    current = _current_work
    if current is not None and not current.done():
        current.cancel()
        await asyncio.gather(current, return_exceptions=True)
    _current_work = None
    worker = _worker_work
    _worker_work = None
    _worker_started_event = None
    _wake_event = None
    if worker is not None:
        worker.cancel()
        await asyncio.gather(worker, return_exceptions=True)
    _set_runtime_state(
        status="stopped",
        phase="stopped",
        reason="not_started",
    )
    notification = _runtime_update_work
    _runtime_update_work = None
    _runtime_update_pending = False
    if notification is not None:
        notification.cancel()
        await asyncio.gather(notification, return_exceptions=True)
    if _publisher is not None:
        await _publisher.stop()
        _publisher = None
    logger.info("Dream scheduler stopped")


def is_running() -> bool:
    return (
        _worker_work is not None
        and not _worker_work.done()
        and _worker_started_event is not None
        and _worker_started_event.is_set()
    )


async def runtime_snapshot() -> DreamRuntimeSnapshot:
    """Return the scheduler's process-local state without DB or model work."""

    worker_running = is_running()
    current = _current_claim
    return DreamRuntimeSnapshot(
        status=_runtime_status,
        phase=_runtime_phase,
        reason=_runtime_reason,
        worker_running=worker_running,
        current_mechanism=_current_mechanism,
        current_subject_kind=current.subject_kind if current is not None else None,
        current_subject_id=current.subject_id if current is not None else None,
        last_cycle_at=_last_cycle_at,
        last_cycle_finished_at=_last_cycle_finished_at,
        next_cycle_at=_next_cycle_at,
        state_changed_at=_state_changed_at,
        cycle_count=_cycle_count,
        last_error_type=_last_error_type,
    )


__all__ = ["is_running", "run_cycle", "runtime_snapshot", "start", "stop"]
