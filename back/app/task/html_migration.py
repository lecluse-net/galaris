"""DbAdmin conversion of task editorial fields, preserving exact legacy sources."""

from typing import Annotated, Literal

from loguru import logger
from pydantic import BaseModel, ConfigDict, Field, TypeAdapter, ValidationError
from sqlalchemy import func, select
from sqlalchemy.ext.asyncio import AsyncSession

from core.database import run_postgres_command
from core.dbadmin import DbAdminAction, DbAdminFatalError, DbAdminPhase, DbAdminRegistry, SchemaTransitionSet
from core.native_runtime import RuntimeFeature, runtime_binary
from core.settings import settings
from core.user import get_current_user_id
from core.util import RichTextError, convert_legacy_to_html

from .models import Task


class _Applied(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)
    status: Literal["applied"]
    converted: Annotated[int, Field(ge=0, le=500)]


class _LegacyRequired(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)
    status: Literal["legacy_required"]


_PAGE_RECEIPT = TypeAdapter(_Applied | _LegacyRequired)


async def _convert_native_page() -> bool:
    # DbAdmin has no acting user. Keep the contextual HistoryMixin write path
    # if an embedded caller supplies a user for its audit fields.
    binary = runtime_binary(RuntimeFeature.TASK_EDITORIAL_PLAIN)
    if binary is None or get_current_user_id() is not None:
        return False
    output = await run_postgres_command(
        binary, "dbadmin-task-editorial-plain", {}, timeout=settings.DBADMIN_COMMAND_TIMEOUT_SECONDS,
    )
    try:
        receipt = _PAGE_RECEIPT.validate_json(output)
    except ValidationError:
        # A transport/protocol failure may follow a committed page. Do not
        # enter the historical handler on an unknown result.
        raise DbAdminFatalError("Native Task editorial migration returned an invalid receipt") from None
    return isinstance(receipt, _Applied)


def needs_conversion(transitions: SchemaTransitionSet) -> bool:
    return transitions.column_added("tasks", "objective_media_type")


async def complete(session: AsyncSession, _transitions: SchemaTransitionSet) -> bool:
    count = await session.scalar(
        select(func.count())
        .select_from(Task)
        .where(Task.objective_media_type != "text/html")
        .execution_options(include_historized=True)
    )
    return int(count or 0) == 0


async def convert_batch(session: AsyncSession, _transitions: SchemaTransitionSet) -> None:
    if await _convert_native_page():
        return
    rows = (
        await session.scalars(
            select(Task)
            .where(Task.objective_media_type != "text/html")
            .order_by(Task.id)
            .limit(500)
            .with_for_update(skip_locked=True)
            .execution_options(include_historized=True)
        )
    ).all()
    for row in rows:
        try:
            converted = (
                convert_legacy_to_html(row.objective, row.objective_media_type)[0]
                if row.objective is not None
                else None
            )
        except RichTextError as exc:
            logger.warning(
                "Task HTML conversion requires review: task={} reason={}", row.id, str(exc)
            )
            continue
        row.objective_legacy_source = row.objective
        row.objective = converted
        row.objective_media_type = "text/html"
    await session.flush()


def register_html_conversion(registry: DbAdminRegistry) -> None:
    registry.register_action(
        DbAdminAction(
            key="app.task.editorial_html",
            phase=DbAdminPhase.AFTER_EXPAND,
            checksum="html-profile-1-preserve-source",
            predicate=needs_conversion,
            handler=convert_batch,
            postcondition=complete,
        )
    )
