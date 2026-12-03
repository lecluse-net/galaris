from __future__ import annotations

from collections.abc import AsyncIterator
from pathlib import Path
from uuid import uuid4

import pytest_asyncio
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent.models import Agent, Title
from core.storage import NativeFileStorage, register_storage, reset_storage_registry
from core.user import UserModel


async def create_memory_task(db: AsyncSession, agent_id: int):
    from app.task.models import Task

    task = Task(label="Synthetic memory retrieval", agent_id=agent_id)
    db.add(task)
    await db.flush()
    return task.id


async def _seed_memory_agents(db: AsyncSession, manager: UserModel | None = None) -> tuple[Agent, Agent]:
    suffix = uuid4().hex[:10]
    title = Title(label=f"Memory test {suffix}", gender="X")
    db.add(title)
    await db.flush()
    first = Agent(
        user=manager,
        title_id=title.id,
        first_name="Alice",
        last_name="Memory",
        code=f"memory-a-{suffix}",
        agent_driver="internal",
    )
    second = Agent(
        user=manager,
        title_id=title.id,
        first_name="Bob",
        last_name="Memory",
        code=f"memory-b-{suffix}",
        agent_driver="internal",
    )
    db.add_all([first, second])
    await db.flush()
    return first, second


@pytest_asyncio.fixture
async def agents(db: AsyncSession) -> tuple[Agent, Agent]:
    return await _seed_memory_agents(db)


@pytest_asyncio.fixture
async def committed_agents(dbadmin_db: AsyncSession) -> tuple[Agent, Agent]:
    manager = UserModel(email=f"memory-manager-{uuid4().hex}@example.test", hashed_password="unused", is_active=True)
    dbadmin_db.add(manager)
    return await _seed_memory_agents(dbadmin_db, manager)


@pytest_asyncio.fixture
async def memory_storage(tmp_path: Path) -> AsyncIterator[Path]:
    from app.document import register_document_search
    from app.memory.file_facade import search_file_resources
    previous_index = register_document_search(search_file_resources)
    reset_storage_registry()
    register_storage(NativeFileStorage(tmp_path, max_bytes=1_000_000))
    try:
        yield tmp_path
    finally:
        register_document_search(previous_index)
        reset_storage_registry()
