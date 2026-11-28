"""Durable identity for native document creation commands."""

import hashlib
from uuid import UUID

from sqlalchemy import func, select

from core.database import get_db


def task_file_creation_key(agent_id: int, task_id: UUID, operation_id: UUID) -> str:
    return f"task-file-create:v1:{agent_id}:{task_id}:{operation_id}"


async def lock_creation_key(key: str) -> None:
    identity = int.from_bytes(hashlib.sha256(key.encode()).digest()[:8], "big", signed=True)
    await get_db().execute(select(func.pg_advisory_xact_lock(identity)))
