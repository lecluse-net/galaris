"""Describe and order the mixed DbAdmin data graph using the packaged runtime."""

from collections.abc import Callable
from functools import cache
from typing import Literal, NotRequired, TypedDict

from pydantic import TypeAdapter, ValidationError

from ..contracts import DbAdminFatalError
from ..dataset import DbAdminAfterMerge
from ..datasource import DatasetContribution, DbAdminNativeDataset, DbAdminNativeReconciler
from ..registry import ReconcilerContribution
from .native_control import local_command


type Kind = Literal["dataset", "reconciler"]


class _Contribution(TypedDict):
    kind: Kind
    key: str
    depends_on: tuple[str, ...]
    required: bool


class _Entry(TypedDict):
    group: str
    contribution: _Contribution
    standalone_bootstrap: NotRequired[bool]


class _Plan(TypedDict):
    datasets: tuple[str, ...]
    reconcilers: tuple[str, ...]


class _Ready(TypedDict):
    status: Literal["ok"]
    plan: _Plan


class _Invalid(TypedDict):
    status: Literal["invalid"]
    message: str


_CATALOGUE = TypeAdapter(list[_Entry])
_PLAN = TypeAdapter(_Ready | _Invalid)


@cache
def _read_catalogue() -> dict[tuple[str, Kind], tuple[_Contribution, ...]]:
    output = local_command("dbadmin-data-catalogue")
    try:
        entries = _CATALOGUE.validate_json(output, strict=True)
    except ValidationError:
        raise DbAdminFatalError("Native DbAdmin returned an invalid data catalogue") from None
    groups: dict[tuple[str, Kind], list[_Contribution]] = {}
    for entry in entries:
        contribution = entry["contribution"]
        groups.setdefault((entry["group"], contribution["kind"]), []).append(contribution)
    return {key: tuple(items) for key, items in groups.items()}


def _group(group: str, kind: Kind) -> tuple[_Contribution, ...]:
    members = _read_catalogue().get((group, kind))
    if not members:
        raise DbAdminFatalError(f"Compiled DbAdmin {kind} group is missing: {group}")
    return members


def native_dataset_keys(group: str) -> frozenset[str]:
    return frozenset(item["key"] for item in _read_catalogue().get((group, "dataset"), ()))


def native_reconciler_keys(group: str) -> frozenset[str]:
    return frozenset(item["key"] for item in _read_catalogue().get((group, "reconciler"), ()))


def native_datasets(
    group: str, *, protected_environment: Callable[[], dict[str, str]] | None = None,
    after_commit: Callable[[str], DbAdminAfterMerge | None] | None = None,
) -> tuple[DbAdminNativeDataset, ...]:
    return tuple(
        DbAdminNativeDataset(
            item["key"], item["depends_on"], item["required"], protected_environment,
            after_commit(item["key"]) if after_commit is not None else None,
        )
        for item in _group(group, "dataset")
    )


def native_reconcilers(
    group: str, *, protected_environment: Callable[[], dict[str, str]] | None = None,
) -> tuple[DbAdminNativeReconciler, ...]:
    return tuple(
        DbAdminNativeReconciler(item["key"], item["depends_on"], item["required"], protected_environment)
        for item in _group(group, "reconciler")
    )


def data_candidate(
    kind: Kind, item: DatasetContribution | ReconcilerContribution, *, include_required: bool = False,
) -> dict[str, object]:
    if isinstance(item, (DbAdminNativeDataset, DbAdminNativeReconciler)):
        return {"owner": "rust", "key": item.key}
    candidate: dict[str, object] = {"owner": "python", "kind": kind, "key": item.key, "depends_on": item.depends_on}
    if include_required:
        candidate["required"] = item.required
    return candidate


def data_plan(
    datasets: dict[str, DatasetContribution], reconcilers: dict[str, ReconcilerContribution],
) -> _Plan:
    if not datasets and not reconcilers:
        return {"datasets": (), "reconcilers": ()}
    candidates = [data_candidate("dataset", item) for item in datasets.values()]
    candidates.extend(data_candidate("reconciler", item) for item in reconcilers.values())
    output = local_command("dbadmin-data-plan", {"candidates": candidates})
    try:
        receipt = _PLAN.validate_json(output, strict=True)
    except ValidationError:
        raise DbAdminFatalError("Native DbAdmin returned an invalid data plan") from None
    if receipt["status"] == "invalid":
        raise ValueError(receipt["message"])
    plan = receipt["plan"]
    if (len(plan["datasets"]) != len(datasets) or set(plan["datasets"]) != set(datasets)
        or len(plan["reconcilers"]) != len(reconcilers) or set(plan["reconcilers"]) != set(reconcilers)):
        raise DbAdminFatalError("Native DbAdmin data plan did not cover every contribution")
    return plan
