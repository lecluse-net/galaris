from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.llm.cost_report import correlated_cost_evidence
from app.llm.dbadmin import register_dbadmin
from app.llm.models import LLMCall
from core.dbadmin import DbAdminRegistry, SchemaTransitionSet


@pytest.mark.asyncio
async def test_retiring_the_cost_register_preserves_paired_and_orphaned_costs(db):
    await db.execute(text("""
        CREATE TABLE public.llm_call_costs (
            id uuid PRIMARY KEY, call_id uuid REFERENCES public.llm_calls(id) ON DELETE SET NULL,
            work_id uuid, agent_id integer, conversation_round_id uuid, correlation_ref varchar(300),
            purpose varchar(120), status varchar(30), started_at timestamptz, completed_at timestamptz,
            cost double precision, inference_cost double precision, cost_estimated boolean,
            is_subscription boolean, evidence jsonb
        )
    """))
    paired, orphan = uuid4(), uuid4()
    db.add(LLMCall(id=paired, cost=.1, usage={"token_detail": 41}, raw_response="Captured response",
                   correlation_ref="test://cost-migration/paired", status="completed"))
    await db.flush()
    await db.execute(text("""
        INSERT INTO public.llm_call_costs (
            id, call_id, correlation_ref, purpose, status, started_at, completed_at,
            cost, inference_cost, cost_estimated, is_subscription, evidence
        ) VALUES
            (:paired, :paired, 'test://cost-migration/paired', NULL, 'completed', now(), now(),
                 .25, .25, false, false, '{"_galaris_cost":{"version":"llm-cost/v1","source":"provider"}}'),
            (:orphan, NULL, 'test://cost-migration/orphan', 'agent.exec', 'error', now(), now(),
                 .5, .5, false, false, '{"_galaris_cost":{"version":"llm-cost/v1","source":"provider"}}')
    """), {"paired": paired, "orphan": orphan})

    registry = DbAdminRegistry()
    register_dbadmin(registry)
    action = next(action for action in registry.actions if action.key == "app.llm.consolidate_call_costs")
    delta = SchemaTransitionSet(removed_tables=frozenset({"llm_call_costs"}))
    assert action.predicate(delta) and not action.predicate(SchemaTransitionSet())
    assert not await action.postcondition(db, delta)
    await action.handler(db, delta)
    assert await action.postcondition(db, delta)
    await action.handler(db, delta)
    assert await action.postcondition(db, delta)
    await db.execute(text("DROP TABLE public.llm_call_costs"))
    assert await action.postcondition(db, delta)

    rows = (await db.scalars(select(LLMCall).where(LLMCall.id.in_((paired, orphan)))
                             .execution_options(include_historized=True, populate_existing=True))).all()
    found = {row.id: row for row in rows}
    assert found[paired].raw_response == "Captured response" and found[paired].usage["token_detail"] == 41
    assert found[orphan].deleted_at is not None and found[orphan].status == "error"
    costs = {row.call_id: row.cost for row in await correlated_cost_evidence("test://cost-migration/")}
    assert costs == {paired: .25, orphan: .5}
