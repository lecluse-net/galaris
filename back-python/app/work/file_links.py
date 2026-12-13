"""Durably attach committed native file creations to their Work working set."""

from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from uuid import UUID, uuid4

from loguru import logger
from sqlalchemy import literal, select
from sqlalchemy.dialects.postgresql import insert

from core.database import get_db, get_db_session

from .models import Work, WorkFileLinkRepair
from .working_set import record_created_file


_BATCH_SIZE = 20
_RETRY_DELAY = timedelta(seconds=30)


@dataclass(frozen=True)
class WorkFileLink:
    work_id: UUID
    operation_id: UUID
    agent_id: int
    runtime: str

    async def stage(self) -> None:
        """Persist the link request in the same transaction as the new resource."""
        await get_db().execute(insert(WorkFileLinkRepair).from_select(
            ["id", "work_id", "operation_uuid", "runtime"],
            select(literal(uuid4()), Work.id, literal(self.operation_id), literal(self.runtime)).where(
                Work.id == self.work_id, Work.agent_id == self.agent_id, Work.deleted_at.is_(None),
            ),
        ).on_conflict_do_nothing(index_elements=["work_id", "operation_uuid"]))


async def complete_work_file_link(
    work_id: UUID, uri: str, name: str, revision: int | None, runtime: str, *, operation_id: UUID | None = None,
) -> None:
    async with get_db_session() as db:
        pending = None
        if operation_id is not None:
            pending = await db.scalar(select(WorkFileLinkRepair).where(
                WorkFileLinkRepair.work_id == work_id, WorkFileLinkRepair.operation_uuid == operation_id,
            ).with_for_update())
        await record_created_file(work_id, uri, name, revision, runtime)
        if pending is not None:
            await db.delete(pending)


async def process_work_file_links() -> int:
    """Repair a bounded batch even when the producing work_items are terminal."""
    from app.services.facade import recover_authorized_work_file_creation

    completed = 0
    for _ in range(_BATCH_SIZE):
        now = datetime.now(timezone.utc)
        async with get_db_session() as db:
            pending = await db.scalar(select(WorkFileLinkRepair).where(
                WorkFileLinkRepair.available_at <= now,
            ).order_by(WorkFileLinkRepair.available_at, WorkFileLinkRepair.id)
                .limit(1).with_for_update(skip_locked=True))
            if pending is None:
                break
            operation_id = pending.operation_uuid
            try:
                async with db.begin_nested():
                    work = await db.get(Work, pending.work_id)
                    if work is not None and work.agent_id is not None:
                        receipt = await recover_authorized_work_file_creation(
                            work.agent_id, pending.runtime, work.id, operation_id,
                        )
                        if receipt is not None:
                            await record_created_file(work.id, receipt.uri, receipt.name or receipt.uri,
                                                      receipt.revision, pending.runtime)
                    await db.delete(pending)
            except Exception as exc:
                pending.available_at = now + _RETRY_DELAY
                logger.warning("Work file link repair will retry operation {} ({})", operation_id, type(exc).__name__)
            else:
                completed += 1
    return completed
