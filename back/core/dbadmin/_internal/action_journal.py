"""Transport for the Rust action journal, without a Python persistence fallback."""

from pathlib import Path
from typing import Literal, TypedDict, TypeVar

from pydantic import TypeAdapter, ValidationError

from core import settings
from core.native_runtime import RuntimeFeature, runtime_supports

from ..contracts import DbAdminFatalError, SchemaTransitionSet
from ..registry import ActionContribution, DbAdminAction, DbAdminNativeAction
from .native_postgres import NATIVE_RUNTIME, postgres_operation


class _Unfinished(TypedDict):
    key: str
    phase: str
    checksum: str
    status: str
    attempts: int
    last_error: str | None


class _Mismatch(TypedDict):
    expected_checksum: str | None
    fatal: bool


class ValidationEntry(TypedDict):
    record: _Unfinished
    mismatch: _Mismatch | None


class _Admitted(TypedDict):
    key: str
    compatible: bool


class NativeReceipt(TypedDict):
    status: Literal["skipped", "already_satisfied", "applied", "deferred", "failed"]
    message: str | None


_T = TypeVar("_T")
_VALIDATION = TypeAdapter(list[ValidationEntry])
_PLAN = TypeAdapter(list[_Admitted])
_MISSING = TypeAdapter(str | None)
_COMMIT = TypeAdapter(bool)
_RECEIPT = TypeAdapter(NativeReceipt)


async def _call(operation: str, response: TypeAdapter[_T], **payload: object) -> _T:
    output = await postgres_operation("action-journal", {"request": {"operation": operation, **payload}})
    try:
        return response.validate_json(output, strict=True)
    except ValidationError:
        raise DbAdminFatalError(f"Native DbAdmin returned an invalid action journal {operation} response") from None


def _action(action: DbAdminAction) -> dict[str, object]:
    return {
        "key": action.key, "phase": action.phase.value, "checksum": action.checksum,
        "required": action.required, "compatible_checksums": sorted(action.compatible_checksums),
    }


def _delta(
    transitions: SchemaTransitionSet, actions: tuple[ActionContribution, ...],
) -> dict[str, object]:
    delta: dict[str, object] = {
        "added_tables": sorted(transitions.added_tables),
        "added_columns": sorted(transitions.added_columns),
        "removed_columns": sorted(transitions.removed_columns),
        "required_columns": sorted({item.key for item in transitions.required_columns}),
    }
    if runtime_supports(Path(NATIVE_RUNTIME).resolve(), RuntimeFeature.SERVICE_NAMING_MIGRATION):
        delta["removed_tables"] = sorted(transitions.removed_tables)
    if any(isinstance(action, DbAdminNativeAction) and action.uses_schema_definitions for action in actions):
        # Send only to runtimes that advertised these triggers. Earlier binaries
        # reject unknown fields when reading a transition.
        delta["definitions"] = [{
            "table_name": item.table_name, "object_name": item.object_name,
            "kind": item.kind, "target_definition": item.target_definition,
        } for item in transitions.definitions]
    return delta


def action_candidate(
    action: ActionContribution, transitions: SchemaTransitionSet | None = None,
) -> dict[str, object]:
    if isinstance(action, DbAdminNativeAction):
        return {"owner": "rust", "key": action.key}
    return {
        "owner": "python", "action": _action(action),
        "triggered": transitions is not None and action.predicate(transitions),
    }


async def validate(actions: tuple[ActionContribution, ...]) -> list[ValidationEntry]:
    return await _call("validate", _VALIDATION, candidates=[action_candidate(action) for action in actions])


async def stage(actions: tuple[ActionContribution, ...], transitions: SchemaTransitionSet) -> None:
    if actions and not await _call(
        "stage", _COMMIT, candidates=[action_candidate(action, transitions) for action in actions],
        delta=_delta(transitions, actions),
    ):
        raise DbAdminFatalError("Native DbAdmin did not confirm action staging")


async def plan(
    actions: tuple[ActionContribution, ...], transitions: SchemaTransitionSet,
) -> dict[str, bool]:
    if not actions:
        return {}
    entries = await _call(
        "plan", _PLAN, candidates=[action_candidate(action, transitions) for action in actions],
        delta=_delta(transitions, actions),
    )
    return {entry["key"]: entry["compatible"] for entry in entries}


async def missing_prerequisite(requirements: frozenset[str]) -> str | None:
    if not requirements:
        return None
    return await _call("prerequisites", _MISSING, requirements=sorted(requirements))


async def previously_completed(key: str) -> bool:
    return await _call("completed", _COMMIT, key=key)


async def record(
    action: DbAdminAction,
    status: Literal["running", "deferred", "failed", "applied", "already_satisfied"],
    *,
    error: str | None = None,
) -> None:
    if not await _call("record", _COMMIT, action=_action(action), status=status, error=error):
        raise DbAdminFatalError(f"Native DbAdmin did not confirm action status for {action.key}")


async def execute_native(action: DbAdminNativeAction, transitions: SchemaTransitionSet) -> NativeReceipt:
    environment = {"ENCRYPTION_MASTER_KEY": settings.ENCRYPTION_MASTER_KEY}
    if action.protected_environment is not None:
        for key, value in action.protected_environment().items():
            if key in environment and environment[key] != value:
                raise DbAdminFatalError(f"Conflicting protected DbAdmin environment setting {key}")
            environment[key] = value
    output = await postgres_operation("run-native-action", {
        "key": action.key, "phase": action.phase.value, "delta": _delta(transitions, (action,)),
    }, protected_environment=environment)
    try:
        return _RECEIPT.validate_json(output, strict=True)
    except ValidationError:
        raise DbAdminFatalError(f"Native DbAdmin returned an invalid action receipt for {action.key}") from None
