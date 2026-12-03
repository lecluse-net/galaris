"""Transport for the native convergence state machine and transitional effects."""

import asyncio
from collections.abc import Awaitable, Callable, Sequence
from pathlib import Path
from traceback import extract_tb
from typing import Literal, NotRequired, TypedDict
from uuid import uuid4

from loguru import logger
from pydantic import TypeAdapter

from core import settings
from core.database import postgres_process
from core.native_runtime import NativeProcess
from core.update_diagnostics import diagnostic_text

from ..contracts import (
    DbAdminFatalError, DbAdminIssue, DbAdminVerdict, RequiredColumnTransition, SchemaTransitionSet,
)
from .action_journal import NativeReceipt, ValidationEntry
from .atlas import AtlasApplyResult, report_atlas_result
from .dataset_merge import DatasetCounts, DatasetReceipt, ReconcilerReceipt
from .native_postgres import parse_schema_plan, remove_atlas_target


_COMMAND = "dbadmin-orchestrate"
_RUNTIME = Path("/usr/local/bin/galaris-runtime")

type _ActionPhase = Literal["before_expand", "after_expand", "after_dataset", "after_contract"]
type _Step = _ActionPhase | Literal[
    "plan", "preflight", "preview", "stage_data", "stage_actions", "validate_actions",
    "prepare_enums", "expand", "verify_expansion", "datasets",
    "reconcilers", "dataset_committed", "check_required_columns", "contract", "verify_final", "validate_final_scope",
]
type _Issues = Literal["none", "nonfatal", "fatal"]
type Evidence = dict[str, object] | bool | _Issues


class _Commit(TypedDict):
    key: str
    counts: DatasetCounts


class StepRequest(TypedDict):
    kind: Literal["step"]
    id: int
    step: _Step
    preserve_data: bool | None
    action_key: NotRequired[str]
    validation: NotRequired[list[ValidationEntry]]
    data_key: NotRequired[str]
    commit: NotRequired[_Commit]
    supports_data_required: NotRequired[bool]


class _Result(TypedDict):
    kind: Literal["result"]
    verdict: Literal["converged", "staged", "degraded", "fatal"]
    failure: str | None


type _AtlasStep = Literal["preview", "expand", "verify_expansion", "contract", "verify_final"]


class _AtlasStart(TypedDict):
    kind: Literal["atlas_begin"]
    step: _AtlasStep
    schema: str


class _AtlasReport(TypedDict):
    plan: str
    changed: bool


class _AtlasEnd(TypedDict):
    kind: Literal["atlas_end"]
    step: _AtlasStep
    schema: str
    dry_run: bool
    report: _AtlasReport | None
    error: str | None


class _Column(TypedDict):
    table: str
    column: str


class _Columns(TypedDict):
    kind: Literal["required_columns"]
    columns: list[_Column]


class _Error(TypedDict):
    kind: Literal["error"]
    message: str


class _Plan(TypedDict):
    kind: Literal["schema_plan"]
    plan: str


class _ActionStart(TypedDict):
    kind: Literal["action_begin"]
    key: str
    phase: _ActionPhase


class ActionResultFrame(TypedDict):
    kind: Literal["action_result"]
    key: str
    phase: _ActionPhase
    receipt: NativeReceipt
    issue: _Issues
    executed: bool


class _DataActivity(TypedDict):
    key: str
    phase: Literal["dataset", "reconciler"]


class _DataStart(_DataActivity):
    kind: Literal["data_begin"]


class _Notice(TypedDict):
    object: str
    message: str


class _DataEvent(_DataActivity):
    kind: Literal["data_event"]
    notice: _Notice | None


class DataResultFrame(_DataActivity):
    kind: Literal["data_result"]
    receipt: DatasetReceipt | ReconcilerReceipt | None
    error: str | None
    required: bool


type _Frame = (
    StepRequest | _Result | _AtlasStart | _AtlasEnd | _Columns | _Error | _Plan
    | _ActionStart | ActionResultFrame | _DataStart | _DataEvent | DataResultFrame
)
_FRAME = TypeAdapter(_Frame)


def issue_severity(issues: Sequence[DbAdminIssue]) -> _Issues:
    if any(issue.fatal for issue in issues):
        return "fatal"
    return "nonfatal" if issues else "none"


async def _run_effect(
    worker_exit: asyncio.Task[int],
    apply: Callable[[StepRequest], Awaitable[Evidence]],
    request: StepRequest,
) -> Evidence:
    stage = request["step"]

    async def perform() -> Evidence:
        try:
            return await apply(request)
        except Exception as exc:
            trace = extract_tb(exc.__traceback__)
            location = f" ({Path(trace[-1].filename).name}:{trace[-1].lineno})" if trace else ""
            detail = diagnostic_text(str(exc), limit=3_800)
            raise DbAdminFatalError(f"DbAdmin phase {stage} failed{location}: {detail}") from exc

    effect = asyncio.create_task(perform())
    try:
        done, _ = await asyncio.wait((effect, worker_exit), return_when=asyncio.FIRST_COMPLETED)
        if effect in done and not effect.cancelled() and effect.exception() is not None:
            return effect.result()
        if worker_exit in done:
            raise DbAdminFatalError(f"Native {_COMMAND} exited {worker_exit.result()} during {stage}")
        return effect.result()
    finally:
        if not effect.done():
            effect.cancel()
            await asyncio.gather(effect, return_exceptions=True)
            if not effect.cancelled() and (error := effect.exception()) is not None:
                logger.error("DbAdmin phase {} cleanup failed: {}", stage, diagnostic_text(str(error)))


async def run_phases(
    dry_run: bool, apply: Callable[[StepRequest], Awaitable[Evidence]],
    *,
    target_sql: str | None, run_atlas: bool,
    report_failure: Callable[[DbAdminIssue], None],
    report_columns: Callable[[tuple[RequiredColumnTransition, ...]], None],
    report_plan: Callable[[str, SchemaTransitionSet], None],
    report_action: Callable[[ActionResultFrame], None],
    report_data: Callable[[DataResultFrame], None],
    protected_environment: dict[str, str] | None = None,
) -> DbAdminVerdict:
    timeout = settings.DBADMIN_COMMAND_TIMEOUT_SECONDS
    atlas = {
        "nonce": uuid4().hex[:30],
        "target_sql": target_sql,
        "timeout_ms": max(1, int(timeout * 1000)),
        "expansion_config": Path(__file__).with_name("expand.hcl").as_uri(),
    } if run_atlas else None
    active: _AtlasStart | None = None
    failed_schemas: set[str] = set()
    native_data = run_atlas and not dry_run
    try:
        # Native stderr is inherited by the operator's update journal.
        async with postgres_process(
            _RUNTIME, _COMMAND, {
                "dry_run": dry_run, "atlas": atlas, "native_actions": run_atlas,
                "data_root": settings.GALARIS_FILE_ROOT if native_data else None,
                "protected_names": sorted(protected_environment or {}),
            }, inherit_stderr=True, protected_environment=protected_environment,
        ) as worker:
            worker_exit = asyncio.create_task(worker.process.wait())
            try:
                previous = "start"
                expected_id = 1
                action: _ActionStart | None = None
                data: _DataStart | None = None
                committed: _Commit | None = None
                while True:
                    frame = await _receive(worker, previous, 3 * timeout + 30.0 if active is not None else timeout + 20.0)
                    if frame["kind"] == "data_begin":
                        if not native_data or data is not None or active is not None or action is not None:
                            raise DbAdminFatalError("Native DbAdmin reported an unexpected data contribution")
                        data = frame
                        committed = None
                        previous = f"{frame['phase']} {frame['key']}"
                        continue
                    if frame["kind"] == "data_event" or frame["kind"] == "data_result":
                        if data is None or (data["phase"], data["key"]) != (frame["phase"], frame["key"]):
                            raise DbAdminFatalError("Native DbAdmin returned evidence for an inactive data contribution")
                        if frame["kind"] == "data_event":
                            if (notice := frame["notice"]) is not None:
                                logger.error("DbAdmin reconciliation deferred: key={} object={} error={}", frame["key"],
                                             diagnostic_text(notice["object"]), diagnostic_text(notice["message"]))
                            continue
                        receipt = frame["receipt"]
                        if (receipt is None) == (frame["error"] is None) or (
                            receipt is not None and receipt["kind"] != frame["phase"]
                        ):
                            raise DbAdminFatalError("Native DbAdmin omitted or contradicted its data receipt")
                        report_data(frame)
                        if receipt is not None and receipt["kind"] == "dataset":
                            committed = {"key": frame["key"], "counts": receipt["counts"]}
                        data = None
                        continue
                    if data is not None:
                        raise DbAdminFatalError("Native DbAdmin continued before confirming its data contribution")
                    if frame["kind"] != "step" or frame["step"] != "dataset_committed":
                        committed = None
                    if frame["kind"] == "action_begin":
                        if active is not None or action is not None or not run_atlas or dry_run:
                            raise DbAdminFatalError("Native DbAdmin reported an unexpected action")
                        action = frame
                        previous = f"{frame['phase']} action {frame['key']}"
                        continue
                    if frame["kind"] == "action_result":
                        expected = (action["phase"], action["key"]) if action is not None else None
                        if (not run_atlas or dry_run or active is not None
                                or (frame["executed"] and expected != (frame["phase"], frame["key"]))
                                or (not frame["executed"] and expected is not None)):
                            raise DbAdminFatalError("Native DbAdmin could not confirm the active action")
                        report_action(frame)
                        action = None
                        continue
                    if action is not None:
                        raise DbAdminFatalError("Native DbAdmin continued before confirming its action")
                    if frame["kind"] == "atlas_begin":
                        if active is not None or not run_atlas:
                            raise DbAdminFatalError("Native DbAdmin reported an unexpected Atlas phase")
                        active = frame
                        previous = frame["step"]
                        continue
                    if frame["kind"] == "atlas_end":
                        if active is None or active["step"] != frame["step"] or active["schema"] != frame["schema"]:
                            raise DbAdminFatalError("Native DbAdmin could not confirm the active Atlas phase")
                        if frame["error"] is not None:
                            failed_schemas.add(frame["schema"])
                            if frame["step"] != "contract":
                                raise DbAdminFatalError(frame["error"])
                            report_failure(DbAdminIssue("contract", frame["error"], fatal=True))
                        elif frame["report"] is not None:
                            report_atlas_result(AtlasApplyResult(**frame["report"]), dry_run=frame["dry_run"])
                        else:
                            raise DbAdminFatalError("Native DbAdmin omitted the Atlas result")
                        active = None
                        continue
                    if active is not None:
                        raise DbAdminFatalError("Native DbAdmin continued before confirming Atlas")
                    if frame["kind"] == "error":
                        status = await worker.wait()
                        raise DbAdminFatalError(f"Native {_COMMAND} exited {status}: {diagnostic_text(frame['message'])}")
                    if frame["kind"] == "required_columns":
                        report_columns(tuple(
                            RequiredColumnTransition(column["table"], column["column"]) for column in frame["columns"]
                        ))
                        continue
                    if frame["kind"] == "schema_plan":
                        report_plan(*parse_schema_plan(frame["plan"]))
                        continue
                    if frame["kind"] == "result":
                        status = await worker.wait()
                        if status:
                            raise DbAdminFatalError(f"Native {_COMMAND} exited {status} after its result")
                        if frame["failure"] is not None:
                            raise DbAdminFatalError(frame["failure"])
                        return DbAdminVerdict(frame["verdict"])

                    if frame["id"] != expected_id or (frame["step"] == "contract") != (frame["preserve_data"] is not None):
                        raise DbAdminFatalError(f"Native {_COMMAND} returned an inconsistent step after {previous}")
                    if (("validation" in frame) != (frame["step"] == "validate_actions")
                            or ("action_key" in frame and (
                                not run_atlas or frame["step"] not in (
                                    "before_expand", "after_expand", "after_dataset", "after_contract",
                                )
                            ))):
                        raise DbAdminFatalError(f"Native {_COMMAND} returned an inconsistent action step after {previous}")
                    if (("commit" in frame) != (frame["step"] == "dataset_committed")
                            or (frame["step"] == "dataset_committed" and (
                                committed is None or committed != frame.get("commit")
                            ))
                            or ("data_key" in frame and (
                                not native_data or frame["step"] not in ("datasets", "reconcilers")
                            ))):
                        raise DbAdminFatalError(f"Native {_COMMAND} returned an inconsistent data step after {previous}")
                    committed = None
                    evidence = await _run_effect(worker_exit, apply, frame)
                    previous = frame["step"]
                    await _send(worker, {"id": expected_id, "step": previous, "evidence": evidence}, previous)
                    expected_id += 1
            finally:
                if active is not None and worker.process.returncode is None:
                    # Permit graceful Atlas exit before the hard-stop fallback.
                    worker.writer.close()
                    try:
                        worker.process.terminate()
                        await worker.wait()
                    except (ProcessLookupError, TimeoutError):
                        pass
                if not worker_exit.done():
                    worker_exit.cancel()
                await asyncio.gather(worker_exit, return_exceptions=True)
    finally:
        if active is not None:
            failed_schemas.add(active["schema"])
        for schema in sorted(failed_schemas):
            try:
                await remove_atlas_target(schema)
            except Exception as exc:
                logger.error("Could not remove Atlas comparison schema {}: {}", schema, diagnostic_text(str(exc)))


async def _send(worker: NativeProcess, receipt: dict[str, object], stage: str) -> None:
    try:
        await worker.send(receipt)
    except (TimeoutError, ConnectionError) as exc:
        code = worker.process.returncode
        outcome = f"exited {code}" if code is not None else "did not read its input"
        raise DbAdminFatalError(f"Native {_COMMAND} {outcome} during {stage}") from exc


async def _receive(worker: NativeProcess, previous: str, timeout: float) -> _Frame:
    try:
        frame = await worker.receive(
            "step", "result", "atlas_begin", "atlas_end", "required_columns", "error", "schema_plan",
            "action_begin", "action_result", "data_begin", "data_event", "data_result", timeout=timeout,
        )
        return _FRAME.validate_python(frame, strict=True)
    except TimeoutError as exc:
        raise DbAdminFatalError(f"Native {_COMMAND} timed out after {previous}") from exc
    except (RuntimeError, ValueError) as exc:
        if worker.reader.at_eof():
            try:
                status = await worker.wait()
            except TimeoutError:
                raise DbAdminFatalError(f"Native {_COMMAND} closed its output after {previous}") from exc
            raise DbAdminFatalError(f"Native {_COMMAND} exited {status} without a result after {previous}") from exc
        raise DbAdminFatalError(f"Native {_COMMAND} returned an invalid frame after {previous}") from exc
