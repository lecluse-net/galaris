from uuid import UUID, uuid4

import pytest
from sqlalchemy import select

from app.dream.models import DreamReceipt
from app.llm.models import LLMCall
from app.task.models import Task
from core.dbadmin import DbAdminPhase, DbAdminRegistry, SchemaTransitionSet
from core.dbadmin.actions import run_actions
from core.user.models import User


@pytest.mark.asyncio
async def test_historical_attribution_preserves_original_requesters_and_unassigned_costs(dbadmin_db) -> None:
    db = dbadmin_db
    requester = User(email="attribution-requester@example.test", hashed_password="unused")
    operator = User(email="attribution-operator@example.test", hashed_password="unused")
    db.add_all([requester, operator])
    await db.flush()
    root = Task(id=uuid4(), label="Original mission", requester_user_id=requester.id)
    child = Task(id=uuid4(), label="Delegated work", source_task_id=root.id, requester_user_id=operator.id)
    receipt = DreamReceipt(mechanism_key="test", subject_kind="task_outcome",
                           subject_id=f"{child.id}:synthetic", status="success")
    maintenance = DreamReceipt(mechanism_key="test", subject_kind="memory_item",
                               subject_id=str(uuid4()), status="success")
    db.add_all([root, child, receipt, maintenance])
    await db.flush()

    archived = LLMCall(task_id=child.id, requester_user_id=operator.id, cost=0.25)
    archived.soft_delete()
    reflection = LLMCall(correlation_ref=f"dream-receipt:{receipt.id}")
    system = LLMCall(correlation_ref=f"dream-receipt:{maintenance.id}", requester_user_id=operator.id)
    direct = LLMCall(requester_user_id=operator.id)
    retained = LLMCall(task_id=child.id, user_id=operator.id)
    last_page = LLMCall(id=UUID(int=(1 << 128) - 1), requester_user_id=requester.id)
    db.add_all([archived, reflection, system, direct, retained, last_page])
    db.add_all(LLMCall(id=UUID(int=index)) for index in range(1, 2002))
    await db.commit()
    registry = DbAdminRegistry()
    registry.register_native_actions("app.llm.journal")
    delta = SchemaTransitionSet(added_columns=frozenset({"llm_calls.user_id"}))
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, delta)
    assert not issues and [result.status.value for result in results] == ["applied"]

    root.requester_user_id = operator.id
    await db.commit()
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, delta)
    assert not issues and [result.status.value for result in results] == ["already_satisfied"]
    rows = dict((await db.execute(
        select(LLMCall.id, LLMCall.user_id).execution_options(include_historized=True)
    )).tuples().all())
    assert rows[archived.id] == rows[reflection.id] == requester.id
    assert rows[direct.id] == rows[retained.id] == operator.id
    assert rows[system.id] is None
    assert rows[last_page.id] == requester.id and rows[UUID(int=1)] is None
    historical = await db.get(LLMCall, archived.id, populate_existing=True, execution_options={"include_historized": True})
    assert historical is not None
    assert historical.requester_user_id == operator.id and historical.cost == 0.25
