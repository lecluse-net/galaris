"""Read compiled action references for phase dispatch during the transition."""

from functools import cache
from typing import NotRequired, TypedDict

from pydantic import TypeAdapter, ValidationError

from ..contracts import DbAdminFatalError, DbAdminPhase
from ..registry import DbAdminNativeAction
from .native_control import local_command


class _Trigger(TypedDict):
    change: str


class _Action(TypedDict):
    key: str
    phase: DbAdminPhase
    required: bool
    when_any: NotRequired[tuple[_Trigger, ...]]


class _Entry(TypedDict):
    group: str
    action: _Action


_CATALOGUE = TypeAdapter(list[_Entry])


@cache
def _read_catalogue() -> dict[str, tuple[DbAdminNativeAction, ...]]:
    output = local_command("dbadmin-action-catalogue")
    try:
        entries = _CATALOGUE.validate_json(output, strict=True)
    except ValidationError:
        raise DbAdminFatalError("Native DbAdmin returned an invalid action catalogue") from None
    groups: dict[str, list[DbAdminNativeAction]] = {}
    for entry in entries:
        action = entry["action"]
        groups.setdefault(entry["group"], []).append(DbAdminNativeAction(
            key=action["key"], phase=action["phase"], required=action["required"],
            uses_schema_definitions=any(
                trigger["change"] in {"definition_target", "definition_kind_target"}
                for trigger in action.get("when_any", ())
            ),
        ))
    return {group: tuple(actions) for group, actions in groups.items()}


def native_actions(group: str) -> tuple[DbAdminNativeAction, ...]:
    actions = _read_catalogue().get(group)
    if not actions:
        raise DbAdminFatalError(f"Compiled DbAdmin action group is missing: {group}")
    return actions


def native_action_keys(group: str) -> frozenset[str]:
    return frozenset(action.key for action in _read_catalogue().get(group, ()))


def native_action(key: str) -> DbAdminNativeAction:
    for actions in _read_catalogue().values():
        for action in actions:
            if action.key == key:
                return action
    raise DbAdminFatalError(f"Unknown compiled DbAdmin action: {key}")
