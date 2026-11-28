"""Durably attach committed native file creations to their Task working set."""

from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from uuid import UUID, uuid4

from loguru import logger
from sqlalchemy import literal, select
from sqlalchemy.dialects.postgresql import insert

from core.database import get_db, get_db_session

from .models import Task, TaskFileLinkRepair
from .working_set import record_created_file


_BATCH_SIZE = 20
_RETRY_DELAY = timedelta(seconds=30)


@dataclass(frozen=True)
class TaskFileLink:
    task_id: UUID
    operation_id: UUID
    agent_id: int
    runtime: str

    async def stage(self) -> None:
        """Persist the link request in the same transaction as the new resource."""
        await get_db().execute(insert(TaskFileLinkRepair).from_select(
            ["id", "task_id", "operation_uuid", "runtime"],
            select(literal(uuid4()), Task.id, literal(self.operation_id), literal(self.runtime)).where(
                Task.id == self.task_id, Task.agent_id == self.agent_id, Task.deleted_at.is_(None),
            ),
        ).on_conflict_do_nothing(index_elements=["task_id", "operation_uuid"]))


async def complete_task_file_link(
    task_id: UUID, uri: str, name: str, revision: int | None, runtime: str, *, operation_id: UUID | None = None,
) -> None:
    async with get_db_session() as db:
        pending = None
        if operation_id is not None:
            pending = await db.scalar(select(TaskFileLinkRepair).where(
                TaskFileLinkRepair.task_id == task_id, TaskFileLinkRepair.operation_uuid == operation_id,
            ).with_for_update())
        await record_created_file(task_id, uri, name, revision, runtime)
        if pending is not None:
            await db.delete(pending)


async def process_task_file_links() -> int:
    """Repair a bounded batch even when the producing tasks are terminal."""
    from app.services.facade import recover_authorized_task_file_creation

    completed = 0
    for _ in range(_BATCH_SIZE):
        now = datetime.now(timezone.utc)
        async with get_db_session() as db:
            pending = await db.scalar(select(TaskFileLinkRepair).where(
                TaskFileLinkRepair.available_at <= now,
            ).order_by(TaskFileLinkRepair.available_at, TaskFileLinkRepair.id)
                .limit(1).with_for_update(skip_locked=True))
            if pending is None:
                break
            operation_id = pending.operation_uuid
            try:
                async with db.begin_nested():
                    task = await db.get(Task, pending.task_id)
                    if task is not None and task.agent_id is not None:
                        receipt = await recover_authorized_task_file_creation(
                            task.agent_id, pending.runtime, task.id, operation_id,
                        )
                        if receipt is not None:
                            await record_created_file(task.id, receipt.uri, receipt.name or receipt.uri,
                                                      receipt.revision, pending.runtime)
                    await db.delete(pending)
            except Exception as exc:
                pending.available_at = now + _RETRY_DELAY
                logger.warning("Task file link repair will retry operation {} ({})", operation_id, type(exc).__name__)
            else:
                completed += 1
    return completed
