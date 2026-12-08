from uuid import uuid4

import pytest
from sqlalchemy import text
from sqlalchemy.exc import DBAPIError

from app.work.dbadmin import register_dbadmin
from app.work.models import Work, WorkAttempt, WorkStatus
from core.dbadmin import DbAdminRegistry, SchemaTransitionSet

pytestmark = pytest.mark.asyncio


@pytest.mark.parametrize("unused_destination_type", [False, True])
async def test_upgrade_renames_work_in_place_and_preserves_attempts_and_policy(db, unused_destination_type):
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    action, = registry.actions
    identity = uuid4()
    db.add(Work(
        id=identity, label="Synthetic upgrade", status=WorkStatus.SUCCESS,
        data={"source_task_id": str(identity), "ref": f"galaris://task/{identity}"},
    ))
    await db.flush()
    db.add(WorkAttempt(
        work_id=identity, attempt_number=1, phase="EXEC", status="SUCCESS",
        worker_id="synthetic", lease_token=uuid4(),
    ))
    await db.flush()
    service_id = await db.scalar(text("UPDATE services SET code = 'task' WHERE code = 'work' RETURNING id"))
    privilege_id = await db.scalar(text("""
        UPDATE privileges SET code = 'TASK_ACCESS' WHERE code = 'WORK_ACCESS' RETURNING id
    """))
    assert service_id is not None
    assert privilege_id is not None
    await db.execute(text("ALTER TABLE work_attempts RENAME COLUMN work_id TO task_id"))
    await db.execute(text("ALTER TABLE work_attempts RENAME TO task_attempts"))
    await db.execute(text("ALTER TABLE work RENAME TO tasks"))
    await db.execute(text("ALTER TYPE workstatus RENAME TO taskstatus"))
    if unused_destination_type:
        await db.execute(text("""
            CREATE TYPE workstatus AS ENUM ('CREATE', 'PAUSE', 'DISPATCH', 'EXEC', 'PLAN', 'SUCCESS', 'ERROR')
        """))

    delta = SchemaTransitionSet(removed_tables=frozenset({"tasks", "task_attempts"}))
    assert action.predicate(delta)
    assert not action.predicate(SchemaTransitionSet())
    assert not await action.postcondition(db, delta)
    await action.handler(db, delta)
    assert await action.postcondition(db, delta)
    row = (await db.execute(text("""
        SELECT w.status::text, w.data, a.attempt_number
        FROM work w JOIN work_attempts a ON a.work_id = w.id WHERE w.id = :id
    """), {"id": identity})).one()
    assert tuple(row) == ("SUCCESS", {
        "source_work_id": str(identity), "ref": f"galaris://work/{identity}",
    }, 1)
    assert await db.scalar(text("SELECT id FROM services WHERE code = 'work'")) == service_id
    assert await db.scalar(text("SELECT id FROM privileges WHERE code = 'WORK_ACCESS'")) == privilege_id
    assert await db.scalar(text("SELECT to_regclass('public.tasks') IS NULL"))


async def test_upgrade_rejects_conflicting_table_instead_of_overwriting_existing_data(db):
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    action, = registry.actions
    await db.execute(text("CREATE TABLE public.tasks (id integer PRIMARY KEY)"))
    await db.execute(text("INSERT INTO public.tasks VALUES (42)"))
    with pytest.raises(DBAPIError):
        async with db.begin_nested():
            await action.handler(db, SchemaTransitionSet(removed_tables=frozenset({"tasks"})))
    assert await db.scalar(text("SELECT id FROM public.tasks")) == 42
    assert await db.scalar(text("SELECT to_regclass('public.work') IS NOT NULL"))
