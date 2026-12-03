"""Host the compatibility effects of the Rust DbAdmin state machine."""

from __future__ import annotations

import importlib
import json
from dataclasses import replace
from datetime import datetime, timezone
from typing import Protocol
from uuid import uuid4
from weakref import WeakSet

from loguru import logger
from pydantic import TypeAdapter

from core import settings
from core.database import run_postgres_command
from core.update_diagnostics import diagnostic_text

from .actions import (
    data_issue, refresh_dataset_consumer, report_dataset_result, report_open_actions, run_actions, run_dataset,
    run_datasets, run_legacy_action, run_reconciler, run_reconcilers, stage_actions, validate_open_actions,
)
from .dataset import DbAdminDatasetResult
from .datasource import DatasetContribution, DbAdminNativeDataset, DbAdminNativeReconciler
from .contracts import (
    DbAdminActionResult,
    DbAdminActionStatus,
    DbAdminFatalError,
    DbAdminIssue,
    DbAdminMode,
    DbAdminPhase,
    DbAdminResult,
    DbAdminVerdict,
    RequiredColumnTransition,
    SchemaTransitionSet,
)
from .journal import persist_result_best_effort
from .registry import ActionContribution, DbAdminAction, DbAdminNativeAction, DbAdminRegistry, ReconcilerContribution, registry
from .scope import DbAdminDdlFilters
from ._internal.action_journal import action_candidate
from ._internal.atlas import AtlasApplyResult
from ._internal.native_postgres import (
    NATIVE_RUNTIME, SchemaTarget, bootstrap_journal as _bootstrap_journal, parse_schema_plan,
    remaining_required_columns, validate_supported_objects,
)
from ._internal.enums import (
    EnumContext,
    prepare_enum_transitions,
    validate_enum_preflight,
)
from ._internal.native_data import data_candidate
from ._internal.orchestration import ActionResultFrame, DataResultFrame, Evidence, StepRequest, issue_severity, run_phases
from ._internal.sync_lock import global_lock


_LOADED_REGISTRIES: WeakSet[DbAdminRegistry] = WeakSet()


class _AtlasEffect(Protocol):
    async def __call__(
        self, target_sql: str | None, *, scope: DbAdminDdlFilters,
        dry_run: bool = False, preserve_data: bool = False,
        nullable_columns: tuple[RequiredColumnTransition, ...] = (),
    ) -> AtlasApplyResult: ...


def _column_evidence(columns: tuple[RequiredColumnTransition, ...]) -> Evidence:
    return {"columns": [{"table": column.table_name, "column": column.column_name} for column in columns]}


def mode_from_environment() -> DbAdminMode:
    if settings.is_dev:
        return DbAdminMode.DEVELOPMENT
    return DbAdminMode.PRODUCTION


def _load_contributions(target_registry: DbAdminRegistry) -> None:
    if target_registry in _LOADED_REGISTRIES:
        return
    modules = importlib.import_module("modules")
    loader = getattr(modules, "load_dbadmin_contributions", None)
    if callable(loader):
        loader(target_registry)
    _LOADED_REGISTRIES.add(target_registry)


_PREFLIGHT = TypeAdapter(dict[str, object])


def build_expansion_preparation(
    preflight: bytes, actions: tuple[DbAdminAction, ...],
    *, data: tuple[dict[str, DatasetContribution], dict[str, ReconcilerContribution]] | None = None,
) -> dict[str, object]:
    """Translate the release-owned legacy registry against exactly one schema plan."""
    plan = _PREFLIGHT.validate_json(preflight, strict=True)
    if plan.get("mode") != "preflight_only" or not isinstance(source := plan.get("source_fingerprint"), str):
        raise DbAdminFatalError("Rust did not provide source evidence for prepared expansion")
    target, transitions = parse_schema_plan(json.dumps(plan.get("schema_plan")))
    result: dict[str, object] = {
        "version": 1, "source_fingerprint": source, "target_fingerprint": target,
        "compiled_action_declarations": plan.get("compiled_action_declarations"),
        "legacy_actions": [action_candidate(action, transitions) for action in actions],
    }
    if data is not None:
        compiled = plan.get("compiled_data_declarations")
        if not isinstance(compiled, list):
            raise DbAdminFatalError("Rust did not provide a compiled data catalogue for prepared expansion")
        datasets, reconcilers = data
        contributions = [data_candidate("dataset", datasets[key], include_required=True) for key in sorted(datasets)]
        contributions.extend(
            data_candidate("reconciler", reconcilers[key], include_required=True) for key in sorted(reconcilers)
        )
        result["version"] = 2
        result["data"] = {"compiled_data_declarations": compiled, "contributions": contributions}
    return result


async def prepare_upgrade_expansion(*, include_data: bool = False) -> dict[str, object]:
    """Read-only compatibility preparation in the matching hybrid release."""
    _load_contributions(registry)
    output = await run_postgres_command(NATIVE_RUNTIME, "dbadmin-upgrade-preflight", {
        "lock_timeout_ms": 60_000,
        "command_timeout_ms": int(settings.DBADMIN_COMMAND_TIMEOUT_SECONDS * 1000),
    }, timeout=settings.DBADMIN_COMMAND_TIMEOUT_SECONDS + 65)
    return build_expansion_preparation(output, tuple(
        action for action in registry.actions if isinstance(action, DbAdminAction)
    ), data=registry.data_contributions() if include_data else None)


def _log_result(result: DbAdminResult) -> None:
    for column in result.transitions.required_columns:
        logger.error(
            "DbAdmin incomplete: {} remains nullable because values are missing; "
            "startup is blocked until its backfill and NOT NULL converge",
            column.key,
        )
    for issue in result.issues:
        logger.error(
            "DbAdmin issue: phase={} object={} fatal={} error={}",
            issue.phase,
            issue.object_name or "-",
            issue.fatal,
            issue.message,
        )
    logger.info(
        "DbAdmin summary: run={} verdict={} issues={} actions={} staged_columns={}",
        result.run_id,
        result.verdict.value,
        len(result.issues),
        len(result.action_results),
        len(result.transitions.required_columns),
    )


def _safe_error(exc: Exception) -> str:
    message = str(exc).replace("\x00", "")
    password = settings.POSTGRES_PASSWORD
    if password:
        message = message.replace(password, "***")
    return message[-4_000:]


def _native_environment(
    actions: tuple[ActionContribution, ...],
    datasets: dict[str, DatasetContribution],
    reconcilers: dict[str, ReconcilerContribution],
) -> dict[str, str]:
    # Forward selected providers' values in the worker environment only. They
    # must not be copied into an evidence frame or inherited by Atlas.
    environment = {"ENCRYPTION_MASTER_KEY": settings.ENCRYPTION_MASTER_KEY}
    for contribution in (*actions, *datasets.values(), *reconcilers.values()):
        if not isinstance(contribution, (DbAdminNativeAction, DbAdminNativeDataset, DbAdminNativeReconciler)) or contribution.protected_environment is None:
            continue
        for key, value in contribution.protected_environment().items():
            if key in environment and environment[key] != value:
                raise DbAdminFatalError(f"Conflicting protected DbAdmin environment setting {key}")
            environment[key] = value
    return environment


async def synchronize_database(
    *,
    mode: DbAdminMode | None = None,
    dry_run: bool = False,
    target_registry: DbAdminRegistry = registry,
    _atlas_effect: _AtlasEffect | None = None,
    _enum_context: EnumContext | None = None,
) -> DbAdminResult:
    """Converge public schema and permanent data without operator interaction."""

    started_at = datetime.now(timezone.utc)
    run_id = str(uuid4())
    resolved_mode = mode or mode_from_environment()
    scope = DbAdminDdlFilters()
    scope.validate()
    target = SchemaTarget()
    fingerprint = ""
    transitions = SchemaTransitionSet()
    action_results: list[DbAdminActionResult] = []
    legacy_actions: dict[str, DbAdminAction] = {}
    datasets: dict[str, DatasetContribution] = {}
    reconcilers: dict[str, ReconcilerContribution] = {}
    issues: list[DbAdminIssue] = []
    remaining: tuple[RequiredColumnTransition, ...] = ()
    verdict = DbAdminVerdict.FATAL

    def report_columns(columns: tuple[RequiredColumnTransition, ...]) -> None:
        nonlocal remaining
        remaining = columns

    def report_plan(plan_fingerprint: str, plan: SchemaTransitionSet) -> None:
        nonlocal fingerprint, transitions
        fingerprint, transitions = plan_fingerprint, plan

    def report_action(frame: ActionResultFrame) -> None:
        receipt = frame["receipt"]
        if receipt["status"] == "skipped":
            return
        phase = DbAdminPhase(frame["phase"])
        message = diagnostic_text(receipt["message"], limit=4_000) if receipt["message"] else ""
        key = frame["key"]
        action_results.append(DbAdminActionResult(key, phase, DbAdminActionStatus(receipt["status"]), message))
        if frame["issue"] != "none":
            detail = message or "native action did not converge"
            logger.error("DbAdmin action incomplete: phase={} key={} error={}", phase.value, key, detail)
            issues.append(DbAdminIssue(phase.value, detail, key, fatal=frame["issue"] == "fatal"))

    def report_data(frame: DataResultFrame) -> None:
        key, phase = frame["key"], frame["phase"]
        if (error := frame["error"]) is not None:
            issues.append(data_issue(phase, key, frame["required"], DbAdminFatalError(error)))
        elif (receipt := frame["receipt"]) is not None:
            if receipt["kind"] == "dataset":
                dataset = datasets.get(key)
                if isinstance(dataset, DbAdminNativeDataset) and dataset.after_commit is None:
                    report_dataset_result(key, DbAdminDatasetResult(**receipt["counts"]))
            else:
                logger.info("DbAdmin reconciler converged: {}", key)

    def report_data_issue(issue: DbAdminIssue | None) -> Evidence:
        if issue is None:
            return "none"
        issues.append(issue)
        return "fatal" if issue.fatal else "nonfatal"

    async def perform(request: StepRequest) -> Evidence:
        nonlocal fingerprint, transitions, remaining
        step = request["step"]
        match step:
            case "plan":
                fingerprint, transitions = await target.plan()
                return _column_evidence(transitions.required_columns)
            case "preflight":
                if _atlas_effect is None:
                    return {"context": _enum_context, "mappings": {
                        transition.name: declared.values
                        for transition in transitions.enums
                        if (declared := target_registry.enum_mapping(transition.name)) is not None
                    }}
                await validate_enum_preflight(transitions.enums, target_registry, context=_enum_context)
                await validate_supported_objects()
            case "preview" | "expand" | "verify_expansion":
                if _atlas_effect is None:
                    raise DbAdminFatalError("The native orchestrator delegated its Atlas pass")
                atlas = await _atlas_effect(
                    target.ddl_override, scope=scope, dry_run=step != "expand",
                    preserve_data=True, nullable_columns=transitions.required_columns,
                )
                if step == "preview":
                    remaining = transitions.required_columns
                    return bool(remaining)
                if step == "verify_expansion":
                    return atlas.changed
            case "stage_data":
                include_required = request.get("supports_data_required", False)
                candidates = [data_candidate("dataset", item, include_required=include_required)
                              for item in datasets.values()]
                candidates.extend(data_candidate("reconciler", item, include_required=include_required)
                                  for item in reconcilers.values())
                return {"candidates": candidates, "after_commit": sorted(
                    item.key for item in datasets.values()
                    if isinstance(item, DbAdminNativeDataset) and item.after_commit is not None
                )}
            case "stage_actions":
                if _atlas_effect is None:
                    actions = target_registry.actions
                    legacy_actions.update((action.key, action) for action in actions if isinstance(action, DbAdminAction))
                    return {"candidates": [action_candidate(action, transitions) for action in actions]}
                target_registry.validate_data_plan()
                await _bootstrap_journal()
                open_issues = await validate_open_actions(target_registry)
                issues.extend(open_issues)
                await stage_actions(target_registry, transitions)
                return issue_severity(open_issues)
            case "validate_actions":
                validation = request.get("validation")
                if validation is None:
                    raise DbAdminFatalError("Native DbAdmin omitted the action validation evidence")
                issues.extend(report_open_actions(validation))
            case "before_expand" | "after_expand" | "after_dataset" | "after_contract":
                if _atlas_effect is None:
                    action_key = request.get("action_key")
                    action = legacy_actions.get(action_key) if action_key is not None else None
                    if action is None or action.phase.value != step:
                        raise DbAdminFatalError("Native DbAdmin requested an unknown compatibility action or phase")
                    result, issue = await run_legacy_action(action, transitions)
                    action_results.append(result)
                    if issue is not None:
                        issues.append(issue)
                        return "fatal" if issue.fatal else "nonfatal"
                    return "none"
                phase_results, phase_issues = await run_actions(target_registry, DbAdminPhase(step), transitions)
                action_results.extend(phase_results)
                issues.extend(phase_issues)
                return issue_severity(phase_issues)
            case "prepare_enums":
                if _atlas_effect is None:
                    raise DbAdminFatalError("The native orchestrator delegated its ENUM batch")
                await prepare_enum_transitions(transitions.enums, target_registry, context=_enum_context)
            case "datasets" | "reconcilers":
                if _atlas_effect is None:
                    key = request.get("data_key")
                    if key is not None:
                        if step == "datasets":
                            dataset = datasets.get(key)
                            if dataset is not None and not isinstance(dataset, DbAdminNativeDataset):
                                return report_data_issue(await run_dataset(dataset))
                        else:
                            reconciler = reconcilers.get(key)
                            if reconciler is not None and not isinstance(reconciler, DbAdminNativeReconciler):
                                return report_data_issue(await run_reconciler(reconciler))
                    raise DbAdminFatalError("Native DbAdmin requested an unknown compatibility data contribution")
                phase_issues = await (run_datasets if step == "datasets" else run_reconcilers)(target_registry)
                issues.extend(phase_issues)
                return issue_severity(phase_issues)
            case "dataset_committed":
                commit = request.get("commit")
                if commit is None:
                    raise DbAdminFatalError("Native DbAdmin omitted the dataset commit")
                dataset = datasets.get(commit["key"])
                if not isinstance(dataset, DbAdminNativeDataset) or dataset.after_commit is None:
                    raise DbAdminFatalError("Native DbAdmin requested an unknown dataset commit hook")
                result = DbAdminDatasetResult(**commit["counts"])
                try:
                    await refresh_dataset_consumer(dataset, result)
                    report_dataset_result(dataset.key, result)
                except Exception as exc:
                    return report_data_issue(data_issue("dataset", dataset.key, dataset.required, exc))
                return "none"
            case "check_required_columns":
                remaining = await remaining_required_columns(transitions.required_columns)
                return _column_evidence(remaining)
            case "contract":
                preserve_data = request["preserve_data"]
                if preserve_data is None or _atlas_effect is None:
                    raise DbAdminFatalError("Missing Atlas contraction scope")
                try:
                    await _atlas_effect(
                        target.ddl_override, scope=scope,
                        preserve_data=preserve_data, nullable_columns=remaining,
                    )
                except DbAdminFatalError as exc:
                    issues.append(DbAdminIssue("contract", _safe_error(exc), fatal=True))
                    return True
                return False
            case "verify_final":
                if _atlas_effect is None:
                    raise DbAdminFatalError("The native orchestrator delegated its Atlas verification")
                final = await _atlas_effect(target.ddl_override, scope=scope, dry_run=True)
                return final.changed
            case "validate_final_scope":
                await validate_supported_objects()
        return {}

    try:
        _load_contributions(target_registry)
        async with global_lock() as lock:
            environment = None
            if _atlas_effect is None and not dry_run:
                datasets, reconcilers = target_registry.data_contributions()
                environment = _native_environment(target_registry.actions, datasets, reconcilers)
            verdict = await lock.supervise(lambda: run_phases(
                dry_run, perform, target_sql=target.ddl_override, run_atlas=_atlas_effect is None,
                report_failure=issues.append, report_columns=report_columns, report_plan=report_plan,
                report_action=report_action, report_data=report_data, protected_environment=environment,
            ))
            if dry_run:
                remaining = transitions.required_columns
    except Exception as exc:
        verdict = DbAdminVerdict.FATAL
        message = _safe_error(exc)
        logger.error("DbAdmin fatal synchronization failure: {}", message)
        issues.append(DbAdminIssue("orchestrator", message, fatal=True))

    result = DbAdminResult(
        run_id=run_id,
        mode=resolved_mode,
        verdict=verdict,
        started_at=started_at,
        finished_at=datetime.now(timezone.utc),
        scope_fingerprint=scope.fingerprint,
        target_fingerprint=fingerprint,
        transitions=replace(transitions, required_columns=remaining),
        action_results=tuple(action_results),
        issues=tuple(issues),
    )
    _log_result(result)
    if not dry_run:
        await persist_result_best_effort(result)
    return result
