"""Execution and durable tracking of registered DbAdmin contributions."""

from __future__ import annotations

from collections.abc import Sequence

from loguru import logger

from core import settings
from core.database import get_db_session
from core.update_diagnostics import diagnostic_text

from ._internal import action_journal
from ._internal.dataset_merge import merge_native_dataset, merge_plain_dataset, run_native_reconciler
from .contracts import (
    DbAdminActionResult,
    DbAdminActionStatus,
    DbAdminFatalError,
    DbAdminIssue,
    DbAdminPhase,
    SchemaTransitionSet,
)
from .dataset import DbAdminDatasetResult, reconcile_dataset
from .datasource import DatasetContribution, DbAdminNativeDataset, DbAdminNativeReconciler
from .registry import DbAdminAction, DbAdminNativeAction, DbAdminRegistry, ReconcilerContribution


def _bounded_error(exc: Exception) -> str:
    message = str(exc).replace("\x00", "")
    if settings.POSTGRES_PASSWORD:
        message = message.replace(settings.POSTGRES_PASSWORD, "***")
    message = diagnostic_text(message, limit=None)
    if len(message) <= 4_000:
        return message
    separator = "\n... diagnostic truncated ...\n"
    return message[:2_000] + separator + message[-(2_000 - len(separator)):]


async def validate_open_actions(registry: DbAdminRegistry) -> tuple[DbAdminIssue, ...]:
    """Never forget an unfinished obligation merely because its code disappeared."""

    return report_open_actions(await action_journal.validate(registry.actions), raise_on_fatal=True)


def report_open_actions(
    entries: Sequence[action_journal.ValidationEntry], *, raise_on_fatal: bool = False,
) -> tuple[DbAdminIssue, ...]:
    issues: list[DbAdminIssue] = []
    # Emit every previous cause before validation can stop at the first mismatch
    # or a retry replaces last_error. Host update journals then retain the initial
    # failure even when the old container and its logs have already disappeared.
    for entry in entries:
        record = entry["record"]
        previous_error = record["last_error"]
        logger.warning(
            "DbAdmin unfinished action: key={} phase={} status={} checksum={} attempts={} previous_error={}",
            record["key"], record["phase"], record["status"], record["checksum"], record["attempts"],
            diagnostic_text(previous_error) if previous_error else "none recorded",
        )
    for entry in entries:
        if (mismatch := entry["mismatch"]) is None:
            continue
        record = entry["record"]
        expected_checksum = mismatch["expected_checksum"]
        message = (
            "Unfinished DbAdmin action is no longer registered"
            if expected_checksum is None else "Unfinished DbAdmin action changed checksum without declared compatibility"
        )
        message = (
            f"{message}: {record['key']}; status={record['status']!r}; "
            f"recorded_checksum={record['checksum']!r}; expected_checksum={expected_checksum!r}"
        )
        if mismatch["fatal"] and raise_on_fatal:
            raise DbAdminFatalError(message)
        issues.append(DbAdminIssue("action_validation", message, record["key"], fatal=mismatch["fatal"]))
        logger.error("DbAdmin unfinished action blocked: key={} reason={}", record["key"], message)
    return tuple(issues)


async def stage_actions(registry: DbAdminRegistry, transitions: SchemaTransitionSet) -> None:
    """Persist obligations before DDL can make their triggering delta disappear."""
    await action_journal.stage(registry.actions, transitions)


async def run_actions(
    registry: DbAdminRegistry,
    phase: DbAdminPhase,
    transitions: SchemaTransitionSet,
) -> tuple[tuple[DbAdminActionResult, ...], tuple[DbAdminIssue, ...]]:
    """Run every applicable action independently and report all failures."""

    results: list[DbAdminActionResult] = []
    issues: list[DbAdminIssue] = []
    actions = tuple(action for action in registry.actions if action.phase is phase)
    admitted = await action_journal.plan(actions, transitions)
    for action in actions:
        if action.key not in admitted:
            continue
        if not admitted[action.key]:
            # validate_open_actions reports the mismatch and protects contraction.
            # Never run changed code against an incompatible partial transformation.
            message = "checksum changed without declared compatibility; source data preserved"
            results.append(DbAdminActionResult(action.key, phase, DbAdminActionStatus.DEFERRED, message))
            issues.append(DbAdminIssue(phase.value, message, action.key, fatal=action.required))
            continue
        if isinstance(action, DbAdminNativeAction):
            try:
                receipt = await action_journal.execute_native(action, transitions)
                if receipt["status"] == "skipped":
                    continue
                status = DbAdminActionStatus(receipt["status"])
                message = receipt["message"]
            except Exception as exc:
                # A process/transport failure can follow a committed native
                # receipt. Do not reopen the obligation based on that failure.
                status = DbAdminActionStatus.FAILED
                message = _bounded_error(exc)
            results.append(DbAdminActionResult(action.key, phase, status, message or ""))
            if status in (DbAdminActionStatus.DEFERRED, DbAdminActionStatus.FAILED):
                detail = message or "native action did not converge"
                logger.error("Native DbAdmin action incomplete: phase={} key={} error={}", phase.value, action.key, detail)
                issues.append(DbAdminIssue(phase.value, detail, action.key, fatal=(
                    action.required and status is DbAdminActionStatus.FAILED
                )))
            continue
        result, issue = await run_legacy_action(action, transitions)
        results.append(result)
        if issue is not None:
            issues.append(issue)
    return tuple(results), tuple(issues)


async def run_legacy_action(
    action: DbAdminAction, transitions: SchemaTransitionSet,
) -> tuple[DbAdminActionResult, DbAdminIssue | None]:
    """Run a single Python effect already admitted by the durable journal."""

    phase = action.phase
    try:
        # Check before a postcondition can query a missing destination.
        missing = await action_journal.missing_prerequisite(action.requires_schema)
        if missing is not None:
            raise DbAdminFatalError(
                f"Action {action.key} in phase {phase.value} requires missing public.{missing}; "
                "check its phase and schema prerequisites"
            )
        async with get_db_session() as session:
            satisfied = await action.postcondition(session, transitions)
        if satisfied:
            await action_journal.record(action, "already_satisfied")
            return DbAdminActionResult(action.key, phase, DbAdminActionStatus.ALREADY_SATISFIED), None

        await action_journal.record(action, "running")
        async with get_db_session() as session:
            await action.handler(session, transitions)
            satisfied = await action.postcondition(session, transitions)
        if not satisfied:
            message = "postcondition not satisfied"
            await action_journal.record(action, "deferred", error=message)
            return (
                DbAdminActionResult(action.key, phase, DbAdminActionStatus.DEFERRED, message),
                DbAdminIssue(phase.value, message, action.key, fatal=False),
            )
        await action_journal.record(action, "applied")
        return DbAdminActionResult(action.key, phase, DbAdminActionStatus.APPLIED), None
    except Exception as exc:
        message = _bounded_error(exc)
        logger.error("DbAdmin action failed: phase={} key={} error={}", phase.value, action.key, message)
        try:
            await action_journal.record(action, "failed", error=message)
        except Exception as persist_exc:
            logger.error("Could not persist failed DbAdmin action {}: {}", action.key, _bounded_error(persist_exc))
        return (
            DbAdminActionResult(action.key, phase, DbAdminActionStatus.FAILED, message),
            DbAdminIssue(phase.value, message, action.key, fatal=action.required),
        )


def report_dataset_result(key: str, result: DbAdminDatasetResult) -> None:
    logger.info(
        "DbAdmin dataset result: key={} inserted={} updated={} restored={} removed={}",
        key, result.inserted, result.updated, result.restored, result.removed,
    )
    logger.info("DbAdmin dataset converged: {}", key)


def data_issue(phase: str, key: str, required: bool, error: Exception) -> DbAdminIssue:
    message = _bounded_error(error)
    logger.error("DbAdmin {} failed: {} error={}", phase, key, message)
    return DbAdminIssue(phase, message, key, fatal=required)


async def refresh_dataset_consumer(dataset: DbAdminNativeDataset, result: DbAdminDatasetResult) -> None:
    if dataset.after_commit is not None:
        # Legacy consumers hydrate caches from the already committed database.
        async with get_db_session() as session:
            await dataset.after_commit(session, result)


async def run_dataset(dataset: DatasetContribution) -> DbAdminIssue | None:
    try:
        if isinstance(dataset, DbAdminNativeDataset):
            result = await merge_native_dataset(dataset)
            await refresh_dataset_consumer(dataset, result)
        else:
            result = await merge_plain_dataset(dataset)
            if result is None:
                async with get_db_session() as session:
                    result = await reconcile_dataset(session, dataset)
        report_dataset_result(dataset.key, result)
    except Exception as exc:
        return data_issue("dataset", dataset.key, dataset.required, exc)
    return None


async def run_datasets(registry: DbAdminRegistry) -> tuple[DbAdminIssue, ...]:
    """Run permanent datasets independently in deterministic order."""

    return tuple([issue for dataset in registry.datasets if (issue := await run_dataset(dataset)) is not None])


async def run_reconciler(reconciler: ReconcilerContribution) -> DbAdminIssue | None:
    try:
        if isinstance(reconciler, DbAdminNativeReconciler):
            await run_native_reconciler(reconciler)
        else:
            async with get_db_session() as session:
                await reconciler.handler(session)
        logger.info("DbAdmin reconciler converged: {}", reconciler.key)
    except Exception as exc:
        return data_issue("reconciler", reconciler.key, reconciler.required, exc)
    return None


async def run_reconcilers(registry: DbAdminRegistry) -> tuple[DbAdminIssue, ...]:
    """Run derived-state reconcilers after every authoritative dataset."""

    return tuple([issue for reconciler in registry.reconcilers if (issue := await run_reconciler(reconciler)) is not None])
