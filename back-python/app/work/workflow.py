"""Typed state machine for the work item lifecycle.

PostgreSQL remains the durable source of truth for leases, attempts, and pauses. This
module only defines phase transitions and the action the scheduler must start; it keeps
no parallel in-memory state.
"""

from dataclasses import dataclass
from enum import Enum
from typing import Final

from .models import Work, WorkStatus
from .schemas import AWAIT_KEY, work_outcome


class WorkAction(str, Enum):
    """Durable actions triggered by the scheduler for a phase."""

    DISPATCH = "dispatch"
    EXECUTE = "execute"
    ADVANCE_PLAN = "advance_plan"


class WorkEvent(str, Enum):
    """Domain events allowed to change a work item phase."""

    ROUTE_TO_EXECUTION = "route_to_execution"
    REASSESS_ORGANIZATION = "reassess_organization"
    ROUTE_TO_PLAN = "route_to_plan"
    START_EXECUTION = "start_execution"
    EXECUTION_SUCCEEDED = "execution_succeeded"
    EXECUTION_FAILED = "execution_failed"
    PLAN_SUCCEEDED = "plan_succeeded"
    PLAN_FAILED = "plan_failed"
    FAIL = "fail"
    INTERRUPT_EXECUTION = "interrupt_execution"
    RECOVER_EXECUTION = "recover_execution"
    RETRY = "retry"
    RETRY_PLAN = "retry_plan"
    RETRY_BLOCKED = "retry_blocked"
    RETRY_BLOCKED_PLAN = "retry_blocked_plan"
    RETRY_CLOSING_ACTION = "retry_closing_action"
    RETRY_DELIVERY = "retry_delivery"
    RETRY_ROUTING = "retry_routing"
    REVISE = "revise"
    CANCEL = "cancel"
    FORCE_TERMINATE = "force_terminate"
    ACTIVATE_PLAN_STEP = "activate_plan_step"
    RESUME_COLLABORATION = "resume_collaboration"
    COORDINATION_SUCCEEDED = "coordination_succeeded"
    COORDINATION_FAILED = "coordination_failed"


class InvalidWorkTransition(ValueError):
    """Transition rejected by the state machine."""

    def __init__(self, current: WorkStatus, event: WorkEvent) -> None:
        self.current = current
        self.event = event
        super().__init__(
            f"Transition {event.value!r} is not allowed from phase {current.value!r}."
        )


@dataclass(frozen=True)
class TransitionRule:
    sources: frozenset[WorkStatus]
    target: WorkStatus


_ACTIVE: Final[frozenset[WorkStatus]] = frozenset(
    {
        WorkStatus.CREATE,
        WorkStatus.PAUSE,  # Read compatibility for legacy rows.
        WorkStatus.DISPATCH,
        WorkStatus.EXEC,
        WorkStatus.PLAN,
    }
)

TRANSITIONS: Final[dict[WorkEvent, TransitionRule]] = {
    WorkEvent.REASSESS_ORGANIZATION: TransitionRule(frozenset({WorkStatus.PLAN}), WorkStatus.CREATE),
    WorkEvent.ROUTE_TO_EXECUTION: TransitionRule(
        frozenset({WorkStatus.CREATE, WorkStatus.DISPATCH}), WorkStatus.DISPATCH
    ),
    WorkEvent.ROUTE_TO_PLAN: TransitionRule(
        frozenset({WorkStatus.CREATE, WorkStatus.DISPATCH, WorkStatus.PLAN}),
        WorkStatus.PLAN,
    ),
    WorkEvent.START_EXECUTION: TransitionRule(
        frozenset({WorkStatus.DISPATCH}), WorkStatus.EXEC
    ),
    WorkEvent.EXECUTION_SUCCEEDED: TransitionRule(
        frozenset({WorkStatus.EXEC}), WorkStatus.SUCCESS
    ),
    WorkEvent.EXECUTION_FAILED: TransitionRule(
        frozenset({WorkStatus.EXEC}), WorkStatus.ERROR
    ),
    WorkEvent.PLAN_SUCCEEDED: TransitionRule(
        frozenset({WorkStatus.PLAN}), WorkStatus.SUCCESS
    ),
    WorkEvent.PLAN_FAILED: TransitionRule(
        frozenset({WorkStatus.PLAN}), WorkStatus.ERROR
    ),
    WorkEvent.FAIL: TransitionRule(_ACTIVE, WorkStatus.ERROR),
    WorkEvent.INTERRUPT_EXECUTION: TransitionRule(
        frozenset({WorkStatus.EXEC}), WorkStatus.DISPATCH
    ),
    WorkEvent.RECOVER_EXECUTION: TransitionRule(
        frozenset({WorkStatus.EXEC}), WorkStatus.DISPATCH
    ),
    WorkEvent.RETRY: TransitionRule(
        frozenset({WorkStatus.ERROR}), WorkStatus.DISPATCH
    ),
    WorkEvent.RETRY_PLAN: TransitionRule(
        frozenset({WorkStatus.ERROR}), WorkStatus.PLAN
    ),
    WorkEvent.RETRY_BLOCKED: TransitionRule(
        frozenset({WorkStatus.SUCCESS}), WorkStatus.DISPATCH
    ),
    WorkEvent.RETRY_BLOCKED_PLAN: TransitionRule(
        frozenset({WorkStatus.SUCCESS}), WorkStatus.PLAN
    ),
    WorkEvent.RETRY_CLOSING_ACTION: TransitionRule(
        frozenset({WorkStatus.SUCCESS}), WorkStatus.DISPATCH
    ),
    WorkEvent.RETRY_DELIVERY: TransitionRule(
        frozenset({WorkStatus.SUCCESS, WorkStatus.ERROR}), WorkStatus.DISPATCH
    ),
    WorkEvent.RETRY_ROUTING: TransitionRule(
        frozenset({WorkStatus.ERROR}), WorkStatus.CREATE
    ),
    WorkEvent.REVISE: TransitionRule(
        frozenset({WorkStatus.DISPATCH}), WorkStatus.CREATE
    ),
    WorkEvent.CANCEL: TransitionRule(_ACTIVE, WorkStatus.ERROR),
    WorkEvent.FORCE_TERMINATE: TransitionRule(_ACTIVE, WorkStatus.ERROR),
    WorkEvent.ACTIVATE_PLAN_STEP: TransitionRule(
        frozenset({WorkStatus.PLAN, WorkStatus.DISPATCH}), WorkStatus.DISPATCH
    ),
    # Collaboration resumes only from its durable non-terminal suspension point. SUCCESS and
    # ERROR are immutable: no automatic event is ever allowed to reopen a terminal Work.
    WorkEvent.RESUME_COLLABORATION: TransitionRule(
        frozenset({WorkStatus.DISPATCH}),
        WorkStatus.DISPATCH,
    ),
    WorkEvent.COORDINATION_SUCCEEDED: TransitionRule(
        frozenset({WorkStatus.CREATE, WorkStatus.PAUSE, WorkStatus.DISPATCH}),
        WorkStatus.SUCCESS,
    ),
    WorkEvent.COORDINATION_FAILED: TransitionRule(
        frozenset({WorkStatus.CREATE, WorkStatus.PAUSE, WorkStatus.DISPATCH}),
        WorkStatus.ERROR,
    ),
}


SCHEDULER_ACTIONS: Final[dict[WorkStatus, WorkAction]] = {
    WorkStatus.CREATE: WorkAction.DISPATCH,
    WorkStatus.DISPATCH: WorkAction.EXECUTE,
    WorkStatus.PLAN: WorkAction.ADVANCE_PLAN,
}


def transition(work: Work, event: WorkEvent) -> WorkStatus:
    """Apply ``event`` or raise; invalid transitions are never silent."""

    rule = TRANSITIONS[event]
    if work.status not in rule.sources:
        raise InvalidWorkTransition(work.status, event)
    if event in (WorkEvent.RETRY_BLOCKED, WorkEvent.RETRY_BLOCKED_PLAN) and not can_retry_blocked(work):
        raise InvalidWorkTransition(work.status, event)
    work.status = rule.target
    return rule.target


def can_retry_blocked(work: Work) -> bool:
    return work_outcome(work.status, work.data) == "BLOCKED" and not isinstance((work.data or {}).get(AWAIT_KEY), dict)


def scheduler_action(status: WorkStatus) -> WorkAction | None:
    """Return the executable action for a phase, or ``None`` for a terminal phase."""

    return SCHEDULER_ACTIONS.get(status)


def can_transition(status: WorkStatus, event: WorkEvent) -> bool:
    """Return whether an event is valid without mutating state."""

    return status in TRANSITIONS[event].sources
