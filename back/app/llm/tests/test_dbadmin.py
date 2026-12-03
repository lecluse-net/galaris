"""Historical costs survive real expansion, partial failure, and Atlas contraction."""

from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.llm.cost_report import correlated_cost_evidence
from app.llm.models import LLMCall
from app.task.models import Task
from core.dbadmin import DbAdminRegistry, DbAdminVerdict, orchestrator
from core.user import UserModel


@pytest.mark.asyncio
async def test_cost_register_retry_attributes_restored_calls_before_atlas_drops_its_source(dbadmin_db, monkeypatch):
    db = dbadmin_db
    registry = DbAdminRegistry()
    registry.register_native_actions("app.llm.journal")
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _: None)

    requester = UserModel(email="synthetic-cost-root@example.test", hashed_password="unused")
    operator = UserModel(email="synthetic-cost-operator@example.test", hashed_password="unused")
    db.add_all([requester, operator])
    await db.flush()
    owner = requester.id
    original = Task(label="Synthetic root task", requester_user_id=owner)
    db.add(original)
    await db.flush()
    delegated = Task(label="Synthetic delegated task", source_task_id=original.id, requester_user_id=operator.id)
    db.add(delegated)
    await db.flush()
    paired, orphan, contradictory = uuid4(), uuid4(), uuid4()
    db.add(LLMCall(id=paired, task_id=delegated.id, cost=.1, usage={"token_detail": 41},
        raw_response="Synthetic response", correlation_ref="test://cost-migration/paired", status="completed"))
    await db.flush()
    await db.execute(text("ALTER TABLE public.llm_calls DROP COLUMN deleted_at, DROP COLUMN user_id"))
    await db.execute(text("""
        CREATE TABLE public.llm_call_costs (
            id uuid PRIMARY KEY, call_id uuid REFERENCES public.llm_calls(id) ON DELETE SET NULL,
            task_id uuid, agent_id integer, conversation_round_id uuid, correlation_ref varchar(300),
            purpose varchar(120), status varchar(30), started_at timestamptz, completed_at timestamptz,
            cost double precision, inference_cost double precision, cost_estimated boolean,
            is_subscription boolean, evidence jsonb
        )
    """))
    await db.execute(text("""
        INSERT INTO public.llm_call_costs (
            id, call_id, task_id, correlation_ref, purpose, status, started_at, completed_at,
            cost, inference_cost, cost_estimated, is_subscription, evidence
        ) VALUES
            (:paired, :paired, :task, 'test://cost-migration/paired', NULL, 'completed', now(), now(),
                 .25, .25, false, false, '{"_galaris_cost":{"version":"llm-cost/v1","source":"provider"}}'),
            (:orphan, NULL, :task, 'test://cost-migration/orphan', 'agent.exec', 'running', now(), NULL,
                 .5, .5, false, false, '{"_galaris_cost":{"version":"llm-cost/v1","source":"provider"}}'),
            (:contradictory, :paired, :task, 'test://cost-migration/mismatch', NULL, 'completed', now(), now(),
                 .4, .4, false, false, '{}')
    """), {"paired": paired, "orphan": orphan, "contradictory": contradictory, "task": delegated.id})
    await db.execute(text("""
        INSERT INTO public.dbadmin_actions (key, phase, checksum, status)
        VALUES ('app.llm.consolidate_call_costs', 'after_expand', 'historized-physical-call-costs-v1', 'failed')
        ON CONFLICT (key) DO UPDATE SET status = excluded.status, checksum = excluded.checksum, finished_at = NULL
    """))
    await db.commit()

    result = await orchestrator.synchronize_database(target_registry=registry)
    assert result.verdict is DbAdminVerdict.FATAL
    issues = {issue.object_name: issue.message for issue in result.issues}
    assert "points to a different physical call" in issues["app.llm.consolidate_call_costs"]
    assert "attribution awaits its retry" in issues["app.llm.attribute_call_users"]
    assert await db.scalar(text("SELECT count(*) FROM public.llm_call_costs")) == 3
    assert (await db.execute(text("""
        SELECT id, cost, user_id FROM public.llm_calls WHERE id = ANY(:ids)
    """), {"ids": [paired, orphan, contradictory]})).all() == [(paired, .1, None)]
    await db.execute(text("DELETE FROM public.llm_call_costs WHERE id = :id"), {"id": contradictory})
    await db.commit()

    result = await orchestrator.synchronize_database(target_registry=registry)
    assert result.verdict is DbAdminVerdict.CONVERGED, result.issues
    assert [action.key for action in result.action_results] == [
        "app.llm.consolidate_call_costs", "app.llm.attribute_call_users",
    ]
    assert await db.scalar(text("SELECT to_regclass('public.llm_call_costs')")) is None
    calls = (await db.scalars(select(LLMCall).where(LLMCall.id.in_((paired, orphan)))
                             .execution_options(include_historized=True, populate_existing=True))).all()
    found = {row.id: row for row in calls}
    assert found[paired].raw_response == "Synthetic response" and found[paired].usage["token_detail"] == 41
    assert found[orphan].deleted_at is not None and found[orphan].status == "cancelled"
    assert found[paired].user_id == found[orphan].user_id == owner
    costs = {row.call_id: row.cost for row in await correlated_cost_evidence("test://cost-migration/")}
    assert costs == {paired: .25, orphan: .5}

    snapshot = text("SELECT id, xmin::text FROM public.llm_calls WHERE id = ANY(:ids) ORDER BY id")
    before = (await db.execute(snapshot, {"ids": [paired, orphan]})).all()
    replay = await orchestrator.synchronize_database(target_registry=registry)
    assert replay.verdict is DbAdminVerdict.CONVERGED and not replay.action_results
    assert (await db.execute(snapshot, {"ids": [paired, orphan]})).all() == before
