"""Persistence and display of bounded DbAdmin run summaries."""

from __future__ import annotations

from datetime import timezone
from typing import Any, TypedDict
from uuid import UUID

from loguru import logger
from pydantic import AwareDatetime, TypeAdapter, ValidationError

from core import settings

from ._internal import action_journal
from ._internal.native_postgres import postgres_operation
from .contracts import DbAdminFatalError, DbAdminResult


class _OperatorSummary(TypedDict):
    run_id: str
    mode: str
    verdict: str
    started_at: AwareDatetime
    finished_at: AwareDatetime
    summary: dict[str, Any]


_LATEST_SUMMARY = TypeAdapter(_OperatorSummary | None)
_COMMIT_ACK = TypeAdapter(bool)


async def action_previously_completed(key: str) -> bool:
    """Historical success survives staging and retries of the same obligation.

    This proves an earlier import ran or was already satisfied, rather than
    asserting that its old source still describes mutable business state.
    """
    return await action_journal.previously_completed(key)


async def persist_result(result: DbAdminResult) -> None:
    """Persist a result after the journal schema exists."""

    if result.started_at.utcoffset() is None or result.finished_at.utcoffset() is None:
        raise DbAdminFatalError("DbAdmin run timestamps must include a time zone")
    output = await postgres_operation("persist-result", {
        "run_id": str(UUID(result.run_id)),
        "mode": result.mode.value,
        "verdict": result.verdict.value,
        "scope_fingerprint": result.scope_fingerprint,
        "target_fingerprint": result.target_fingerprint,
        "started_at": result.started_at.isoformat(),
        "finished_at": result.finished_at.isoformat(),
        "issue_count": len(result.issues),
        "fatal_issue_count": sum(issue.fatal for issue in result.issues),
        "action_count": len(result.action_results),
        "required_columns_remaining": [item.key for item in result.transitions.required_columns],
        "issues": [
            {
                "phase": issue.phase,
                "object_name": issue.object_name,
                "fatal": issue.fatal,
                "message": issue.message[-4_000:],
            }
            for issue in result.issues[:100]
        ],
    })
    try:
        committed = _COMMIT_ACK.validate_json(output, strict=True)
    except ValidationError:
        raise DbAdminFatalError("Native DbAdmin returned an invalid run journal acknowledgement") from None
    if not committed:
        raise DbAdminFatalError("Native DbAdmin did not confirm the run journal commit")


async def latest_summary() -> dict[str, Any] | None:
    """Return the latest persisted operator summary."""

    output = await postgres_operation("latest-summary", {})
    try:
        run = _LATEST_SUMMARY.validate_json(output, strict=True)
    except ValidationError:
        raise DbAdminFatalError("Native DbAdmin returned an invalid run summary") from None
    if run is None:
        return None
    return {
        **run,
        "started_at": run["started_at"].astimezone(timezone.utc).isoformat(),
        "finished_at": run["finished_at"].astimezone(timezone.utc).isoformat(),
    }


async def persist_result_best_effort(result: DbAdminResult) -> None:
    try:
        await persist_result(result)
    except Exception as exc:
        message = str(exc).replace("\x00", "")
        if settings.POSTGRES_PASSWORD:
            message = message.replace(settings.POSTGRES_PASSWORD, "***")
        logger.error(
            "DbAdmin could not persist its final diagnostic: {}",
            message[-4_000:],
        )
