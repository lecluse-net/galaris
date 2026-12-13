"""Retire the old schema/control metadata, preserving the corresponding WorkItems."""

from copy import deepcopy

import pytest
from sqlalchemy import select, text

from app.goal import dbadmin
from app.goal.tests.test_autonomous_goal import setup_cycle
from app.work import Work, WorkCreate, WorkStatus, work_service
from core.dbadmin import SchemaTransitionSet


DELTA = SchemaTransitionSet(removed_columns=frozenset({"goal_cycles.review_work_id"}))


async def legacy_graph(session):
    goal, cycle, source = await setup_cycle(session)
    source.data = {**(source.data or {}), "retention_reasons": ["goal_judgement"]}
    identities = []
    for marked in (False, True):
        data = {"retention_reasons": ["goal_judgement", "synthetic_other_owner"],
                "synthetic_checkpoint": {"preserve": True}}
        if marked:
            data["goal_review"] = {"cycle": str(cycle.id)}
        work = work_service.build(WorkCreate(label="Synthetic ordinary work", objective="<p>Preserve this work item.</p>",
            agent_id=source.agent_id, goal_id=goal.id, parent_id=source.id,
            status=WorkStatus.EXEC if marked else WorkStatus.SUCCESS, cost=0.2, data=data))
        work.feedback = "Synthetic acquired result."
        session.add(work)
        await session.flush()
        identities.append(work.id)
    await session.execute(text("""ALTER TABLE public.goal_cycles ADD COLUMN review_work_id uuid
        REFERENCES public.work(id) ON DELETE SET NULL"""))
    await session.execute(text("CREATE UNIQUE INDEX ix_goal_cycles_review_work_id ON public.goal_cycles(review_work_id)"))
    await session.execute(text("UPDATE public.goal_cycles SET review_work_id=:work WHERE id=:cycle"),
        {"work": identities[0], "cycle": cycle.id})
    await session.commit()
    return source.id, identities


async def work_snapshots(session, identities):
    work_items = list(await session.scalars(select(Work).where(Work.id.in_(identities))
        .execution_options(populate_existing=True)))
    return {work.id: {"row": (await session.execute(text(
        "SELECT to_jsonb(t)-'data' FROM public.work t WHERE id=:id"), {"id": work.id})).scalar_one(),
        "data": deepcopy(work.data)} for work in work_items}


def test_retirement_is_triggered_only_by_its_removed_column():
    assert dbadmin.needs_review_retirement(DELTA)
    assert not dbadmin.needs_review_retirement(SchemaTransitionSet())
    assert not dbadmin.needs_review_retirement(SchemaTransitionSet(removed_columns=frozenset({"goals.unrelated"})))


@pytest.mark.asyncio
async def test_metadata_retirement_is_atomic_idempotent_and_preserves_work_state(db):
    source_id, retired_ids = await legacy_graph(db)
    identities = [source_id, *retired_ids]
    before = await work_snapshots(db, identities)
    assert not await dbadmin.review_retirement_complete(db, DELTA)
    with pytest.raises(RuntimeError, match="Synthetic interruption"):
        async with db.begin_nested():
            await dbadmin.retire_review_metadata(db, DELTA)
            raise RuntimeError("Synthetic interruption")
    assert await work_snapshots(db, identities) == before
    await dbadmin.retire_review_metadata(db, DELTA)
    assert await dbadmin.review_retirement_complete(db, DELTA)
    await dbadmin.retire_review_metadata(db, DELTA)
    after = await work_snapshots(db, identities)
    assert set(after) == set(before)
    assert after[source_id] == before[source_id]
    for identity in retired_ids:
        assert after[identity]["row"] == before[identity]["row"]
        expected_data = deepcopy(before[identity]["data"])
        expected_data.pop("goal_review", None)
        expected_data["retention_reasons"] = ["synthetic_other_owner"]
        assert after[identity]["data"] == expected_data
