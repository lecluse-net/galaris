"""Call the Rust owner of the Atlas plan, apply, and comparison schema."""

from dataclasses import dataclass
from pathlib import Path
from typing import TypedDict
from uuid import uuid4

from loguru import logger
from pydantic import TypeAdapter, ValidationError

from core import settings
from core.update_diagnostics import diagnostic_text

from ..contracts import DbAdminFatalError, RequiredColumnTransition
from ..scope import DbAdminDdlFilters
from .native_postgres import postgres_operation, remove_atlas_target


@dataclass(frozen=True, slots=True)
class AtlasApplyResult:
    plan: str
    changed: bool


class _AtlasResult(TypedDict):
    plan: str
    changed: bool


_RESULT = TypeAdapter(_AtlasResult)


async def apply_target(
    target_sql: str | None,
    *,
    scope: DbAdminDdlFilters,
    dry_run: bool = False,
    preserve_data: bool = False,
    nullable_columns: tuple[RequiredColumnTransition, ...] = (),
) -> AtlasApplyResult:
    scope.validate()
    schema = f"dbadmin_dev_{uuid4().hex}"
    timeout = settings.DBADMIN_COMMAND_TIMEOUT_SECONDS
    try:
        output = await postgres_operation("atlas-sync", {
            "schema": schema,
            "target_sql": target_sql,
            "dry_run": dry_run,
            "expansion_config": Path(__file__).with_name("expand.hcl").as_uri() if preserve_data else None,
            "nullable_columns": [
                {"table": column.table_name, "column": column.column_name} for column in nullable_columns
            ],
            "timeout_ms": max(1, int(timeout * 1000)),
        }, timeout=3 * timeout + 30.0, termination_grace=2.0)
        try:
            result = AtlasApplyResult(**_RESULT.validate_json(output, strict=True))
        except ValidationError:
            raise DbAdminFatalError("Native DbAdmin returned an invalid Atlas synchronization result") from None
    except BaseException:
        # The native pass normally cleans up before replying. This is a fallback
        # while the lock is held, even when the child was killed during cleanup.
        try:
            await remove_atlas_target(schema)
        except Exception as exc:
            logger.error("Could not remove Atlas comparison schema {}: {}", schema, diagnostic_text(str(exc)))
        raise
    report_atlas_result(result, dry_run=dry_run)
    return result


def report_atlas_result(result: AtlasApplyResult, *, dry_run: bool) -> None:
    if not result.changed:
        logger.info("Atlas public schema is already converged")
    else:
        logger.info("Atlas public-schema plan contains changes")
        if dry_run:
            logger.info("Atlas dry-run plan:\n{}", result.plan)
        else:
            logger.debug("Atlas public-schema plan:\n{}", result.plan)
