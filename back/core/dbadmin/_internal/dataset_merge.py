"""Use the SQLx merge for plain permanent datasets without Python callbacks."""

import asyncio
from pathlib import Path
from typing import Annotated, Literal, TypedDict

from loguru import logger
from pydantic import Field, TypeAdapter, ValidationError
from pydantic_core import to_jsonable_python

from core import settings
from core.database import postgres_process
from core.update_diagnostics import diagnostic_text

from ..contracts import DbAdminFatalError
from ..datasource import DbAdminNativeDataset, DbAdminNativeReconciler
from ..dataset import DbAdminDataset, DbAdminDatasetResult
from .native_postgres import NATIVE_RUNTIME, postgres_operation


_Count = Annotated[int, Field(ge=0)]


class DatasetCounts(TypedDict):
    inserted: _Count
    updated: _Count
    restored: _Count
    removed: _Count


_COUNTS = TypeAdapter(DatasetCounts)


class DatasetReceipt(TypedDict):
    kind: Literal["dataset"]
    counts: DatasetCounts


class ReconcilerReceipt(TypedDict):
    kind: Literal["reconciler"]


class _Progress(TypedDict):
    kind: Literal["progress"]


class _Notice(TypedDict):
    kind: Literal["notice"]
    object: str
    message: str


class _Failure(TypedDict):
    kind: Literal["error"]
    message: str


_DATASET_RECEIPT = TypeAdapter(DatasetReceipt)
_RECONCILER_FRAME = TypeAdapter(ReconcilerReceipt | _Progress | _Notice | _Failure)


async def merge_plain_dataset(dataset: DbAdminDataset) -> DbAdminDatasetResult | None:
    if (
        dataset.table.schema not in (None, "public")
        or callable(dataset.rows)
        or dataset.column_mergers
        or dataset.after_merge is not None
    ):
        # A Python provider or observer can take locks or write before/after
        # the merge. Its transaction cannot be split across runtimes.
        return None
    return await _merge("merge-dataset", {"dataset": {
        "table": str(dataset.table.name),
        "natural_key": dataset.natural_key,
        "rows": to_jsonable_python(dataset.rows),
        "update_columns": dataset.update_columns,
        "update_only_null": dataset.update_only_null,
        "delete_missing": dataset.delete_missing,
    }})


async def merge_native_dataset(dataset: DbAdminNativeDataset) -> DbAdminDatasetResult:
    output = await postgres_operation(
        "run-native-data", {"key": dataset.key},
        protected_environment=dataset.protected_environment() if dataset.protected_environment is not None else None,
    )
    try:
        receipt = _DATASET_RECEIPT.validate_json(output, strict=True)
    except ValidationError:
        raise DbAdminFatalError(f"Native DbAdmin returned an invalid dataset receipt for {dataset.key}") from None
    return DbAdminDatasetResult(**receipt["counts"])


async def run_native_reconciler(reconciler: DbAdminNativeReconciler) -> None:
    async with postgres_process(
        Path(NATIVE_RUNTIME), "dbadmin-run-native-data",
        {"key": reconciler.key, "file_root": settings.GALARIS_FILE_ROOT},
        inherit_stderr=True,
        protected_environment=(
            reconciler.protected_environment() if reconciler.protected_environment is not None else None
        ),
    ) as worker:
        while True:
            try:
                # Each committed page advances the timeout. Deferred objects
                # are reported as they occur, without buffering a full sweep.
                frame = _RECONCILER_FRAME.validate_python(await worker.receive(
                    "progress", "notice", "error", "reconciler", timeout=settings.DBADMIN_COMMAND_TIMEOUT_SECONDS,
                ), strict=True)
            except TimeoutError:
                raise DbAdminFatalError(f"Native DbAdmin reconciler {reconciler.key} stopped reporting progress") from None
            except (RuntimeError, ValueError, ValidationError) as exc:
                raise DbAdminFatalError(f"Invalid native DbAdmin reconciler receipt for {reconciler.key}: {exc}") from exc
            if frame["kind"] == "notice":
                logger.error("DbAdmin reconciliation deferred: key={} object={} error={}", reconciler.key,
                             diagnostic_text(frame["object"]), diagnostic_text(frame["message"]))
                continue
            if frame["kind"] == "progress":
                continue
            if frame["kind"] == "error":
                # The terminal error is the primary cause even if the worker
                # fails to close its pipe cleanly.
                cause = diagnostic_text(frame["message"])
                try:
                    code = await worker.wait()
                except TimeoutError:
                    raise DbAdminFatalError(
                        f"Native dbadmin-run-native-data failed for {reconciler.key}: {cause}\n"
                        "Could not observe the exit status",
                    ) from None
                raise DbAdminFatalError(f"Native dbadmin-run-native-data exited {code} for {reconciler.key}: {cause}")
            async with asyncio.timeout(5):
                trailing = await worker.reader.read(1)
            if trailing or await worker.wait() != 0:
                raise DbAdminFatalError(f"Native DbAdmin reconciler {reconciler.key} did not finish cleanly")
            return


async def _merge(command: str, payload: dict[str, object]) -> DbAdminDatasetResult:
    output = await postgres_operation(command, payload)
    try:
        counts = _COUNTS.validate_json(output, strict=True)
    except ValidationError:
        raise DbAdminFatalError("Native DbAdmin returned invalid dataset counters") from None
    return DbAdminDatasetResult(**counts)
