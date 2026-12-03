"""Choose the next Planner action without applying any Task transitions."""

from enum import StrEnum
from typing import TypedDict

from core.native_runtime import RuntimeFeature, native_process, runtime_binary

from .contracts import HarnessFailure, TaskPhase
from .execution_errors import HarnessExecutionError


class ChildState(TypedDict):
    phase: TaskPhase
    retry_pending: bool
    blocked: bool
    objective_blocked: bool
    paused_for_plan: bool
    held_by_user: bool


class PlanState(TypedDict):
    cursor: int
    step_count: int
    collection: bool
    inventory_frozen: bool
    prior_failure: bool
    child: ChildState | None


class PlanAction(StrEnum):
    FINALIZE = "finalize"
    EXPAND_COLLECTION = "expand_collection"
    MATERIALIZE = "materialize"
    WAIT = "wait"
    REACTIVATE = "reactivate"
    FAIL_ERROR = "fail_error"
    FAIL_BLOCKED = "fail_blocked"
    RECOVER_BLOCKED = "recover_blocked"
    FREEZE_INVENTORY = "freeze_inventory"
    ADVANCE = "advance"


def _python_action(state: PlanState) -> PlanAction:
    cursor, collection = state["cursor"], state["collection"]
    if cursor >= state["step_count"]:
        return PlanAction.EXPAND_COLLECTION if collection else PlanAction.FINALIZE
    child = state["child"]
    if child is None:
        return PlanAction.MATERIALIZE
    if child["phase"] == TaskPhase.ERROR:
        return PlanAction.WAIT if child["retry_pending"] else PlanAction.FAIL_ERROR
    if child["phase"] == TaskPhase.SUCCESS:
        if child["blocked"]:
            if child["objective_blocked"] or state["prior_failure"] or (collection and cursor == 0):
                return PlanAction.FAIL_BLOCKED
            return PlanAction.RECOVER_BLOCKED
        if collection and cursor == 0 and not state["inventory_frozen"]:
            return PlanAction.FREEZE_INVENTORY
        return PlanAction.ADVANCE
    return PlanAction.REACTIVATE if child["paused_for_plan"] and not child["held_by_user"] else PlanAction.WAIT


async def next_plan_action(state: PlanState) -> PlanAction:
    binary = runtime_binary(RuntimeFeature.PLANNER)
    if binary is None:
        return _python_action(state)
    try:
        async with native_process(binary, "planner-advance") as process:
            await process.send(dict(state))
            result = await process.receive("complete")
            if await process.wait():
                raise RuntimeError("The Rust Planner did not close its state decision.")
            return PlanAction(result["action"])
    except (OSError, RuntimeError, ValueError, KeyError) as exc:
        # Choosing a transition has no external effect. Let the scheduler retry
        # from a fresh snapshot after a failed subprocess, before applying anything.
        raise HarnessExecutionError(HarnessFailure(
            code="unavailable", message=f"Rust Planner state decision failed: {exc}"[:4000],
            retry="safe", effects="none",
        )) from exc
