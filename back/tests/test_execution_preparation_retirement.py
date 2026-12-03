"""Upgrade-only coverage: remove obsolete data without changing admitted work."""

import json
from uuid import UUID, uuid4

import pytest
from sqlalchemy import select, text

from app.lab.models import LabEvaluationDataset, LabEvaluationRun
from app.llm.models import LLMCall, LLMCallEvent, LLMInference, LLMInferenceAttempt, LLMInferenceCommand
from app.task.models import Task, TaskAttempt, TaskStatus
from core.database import run_postgres_command
from core.dbadmin import DbAdminNativeAction, DbAdminRegistry, SchemaTransitionSet
from dbadmin_composition import (
    _execution_preparation_is_purged,
    _purge_execution_preparation,
    _retires_execution_preparation,
    register_dbadmin,
)


def test_cutover_requires_removed_task_column():
    assert not _retires_execution_preparation(SchemaTransitionSet())
    assert _retires_execution_preparation(SchemaTransitionSet(
        removed_columns=frozenset({"tasks.briefing_result"}),
    ))


@pytest.mark.asyncio
async def test_compiled_taskstatus_mapping_turns_legacy_briefing_into_dispatch(committed_database):
    async with committed_database.begin() as db:
        # Keep the canonical Task dependencies isolated on their current type.
        await db.execute(text("ALTER TYPE public.taskstatus RENAME TO current_taskstatus_fixture"))
        await db.execute(text("CREATE TYPE public.taskstatus AS ENUM ('CREATE', 'BRIEFING')"))
        await db.execute(text("CREATE TABLE public.execution_enum_fixture (status public.taskstatus NOT NULL)"))
        await db.execute(text("INSERT INTO public.execution_enum_fixture VALUES ('BRIEFING')"))
    assert json.loads(await run_postgres_command("/usr/local/bin/galaris-runtime", "dbadmin-prepare-enums", {
        "transitions": [{"name": "taskstatus", "live_values": ["CREATE", "BRIEFING"], "target_values": ["CREATE", "DISPATCH"]}],
        "mappings": {}, "apply": True, "context": None,
    }, timeout=20)) is True
    async with committed_database() as db:
        assert await db.scalar(text("SELECT status::text FROM public.execution_enum_fixture")) == "DISPATCH"


async def _seed_execution_preparation(db):
    task = Task(
        label="Synthetic admitted work", objective="<p>Create a report</p>",
        status=TaskStatus.DISPATCH, forced_route="BRIEFING", effort="high", paused=True,
        data={"briefing_used": True, "plan_tools": ["search_web"],
              "history": "before<execution_briefing>obsolete</execution_briefing>after"},
        dispatch_result={"prompt": "Synthetic routing", "decision": {"route": "BRIEFING", "effort": "high"}},
    )
    retired = LabEvaluationDataset(name="Synthetic retired experiment", mechanism="briefing")
    retained = LabEvaluationDataset(
        name="Synthetic retained experiment", mechanism="dispatcher",
        parameters={"pipeline_policy": {"use_briefing": True, "briefing_efforts": ["high"], "use_planner": True}},
    )
    inference = LLMInference(request={"purpose": "lab.mechanism_run", "output": {"contract": "galaris.briefing/v1"}})
    old_dispatch = LLMInference(request={"output": {"contract": "galaris.dispatcher.active/v3"}})
    current = LLMInference(request={"output": {"contract": "galaris.dispatcher.active/v4"}})
    db.add_all([task, retired, retained, inference, old_dispatch, current])
    await db.flush()
    current.replay_of_id = inference.id
    run = LabEvaluationRun(dataset_id=retired.id)
    attempt = LLMInferenceAttempt(inference_id=inference.id, number=1)
    task_attempt = TaskAttempt(task_id=task.id, attempt_number=1, phase="BRIEFING",
                               worker_id="synthetic", lease_token=uuid4())
    db.add_all([run, attempt, task_attempt])
    await db.flush()
    call = LLMCall(inference_attempt_id=attempt.id, purpose="agent.briefing", task_id=task.id)
    retained_call = LLMCall(purpose="agent.exec", task_id=task.id,
                           prompt="Objective\n<execution_briefing>obsolete</execution_briefing>\nContext")
    command = LLMInferenceCommand(id=uuid4(), inference_id=inference.id,
                                   attempt_id=attempt.id, action="replay", replay_id=current.id)
    db.add_all([call, retained_call, command])
    await db.flush()
    db.add(LLMCallEvent(call_id=call.id, sequence=1, inference_id=inference.id, payload={}))
    await db.flush()
    return task, retired, retained, inference, old_dispatch, current, run, task_attempt, call, retained_call


@pytest.mark.asyncio
async def test_cutover_purges_archives_atomically_and_preserves_tasks(db):
    task, retired, retained, inference, old_dispatch, current, run, task_attempt, call, retained_call = (
        await _seed_execution_preparation(db)
    )
    delta = SchemaTransitionSet(removed_columns=frozenset({"tasks.briefing_result"}))
    assert not await _execution_preparation_is_purged(db, delta)

    with pytest.raises(RuntimeError, match="rollback proof"):
        async with db.begin_nested():
            await _purge_execution_preparation(db, delta)
            assert await _execution_preparation_is_purged(db, delta)
            raise RuntimeError("rollback proof")
    assert not await _execution_preparation_is_purged(db, delta)
    assert await db.scalar(select(LLMCall.id).where(LLMCall.id == call.id)) == call.id

    await _purge_execution_preparation(db, delta)
    await _purge_execution_preparation(db, delta)
    assert await _execution_preparation_is_purged(db, delta)
    await db.refresh(task)
    await db.refresh(retained)
    await db.refresh(current)
    await db.refresh(task_attempt)
    await db.refresh(retained_call)
    assert retained_call.prompt.split() == ["Objective", "Context"]
    assert (task.objective, task.effort, task.paused, task.status) == (
        "<p>Create a report</p>", "high", True, TaskStatus.DISPATCH,
    )
    assert task.forced_route == "EXEC"
    assert task.get_dispatch_result().decision.route == "EXEC"
    assert task.data == {"plan_tools": ["search_web"], "history": "beforeafter"}
    assert retained.parameters == {"pipeline_policy": {"use_planner": True}}
    assert task_attempt.phase == "DISPATCH"
    assert current.replay_of_id is None
    for table, key in (("llm_calls", call.id), ("llm_inferences", inference.id),
                       ("llm_inferences", old_dispatch.id), ("lab_evaluation_datasets", retired.id),
                       ("lab_evaluation_runs", run.id)):
        assert await db.scalar(text(f'SELECT count(*) FROM "{table}" WHERE id = :id'), {"id": key}) == 0
    assert await db.scalar(select(LLMCall.id).where(LLMCall.id == retained_call.id)) == retained_call.id


async def _execution_snapshot(db):
    return {
        table: (await db.execute(text(f"SELECT to_jsonb(row) FROM public.{table} row ORDER BY id"))).scalars().all()
        for table in (
            "tasks", "task_attempts", "lab_evaluation_datasets", "lab_evaluation_runs", "llm_inferences",
            "llm_inference_attempts", "llm_inference_commands", "llm_calls", "llm_call_events", "memory_automation_jobs",
        )
    }


@pytest.mark.asyncio
async def test_native_retirement_matches_python_and_resumes_after_late_snapshot_failure(committed_database):
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    action = next(item for item in registry.actions if item.key == "app.agent.retire_execution_preparation")
    if not isinstance(action, DbAdminNativeAction):
        pytest.skip("This image uses the historical Python execution retirement")
    assert action.phase.value == "before_expand"

    async def execute(delta):
        return json.loads(await run_postgres_command("/usr/local/bin/galaris-runtime", "dbadmin-run-native-action", {
            "key": action.key, "phase": action.phase.value, "delta": delta,
        }, timeout=40))

    late = UUID(int=(1 << 128) - 1)
    neighbor = uuid4()
    authored = "An authored <execution_briefing>example</execution_briefing> stays untouched"
    async with committed_database.begin() as db:
        task, _, retained, _, _, current, *_ = await _seed_execution_preparation(db)
        task_id, retained_id, current_id = task.id, retained.id, current.id
        db.add_all(
            Task(
                id=identity, label="Synthetic snapshot page", objective="Synthetic existing work",
                status=TaskStatus.DISPATCH, paused=True, data={"use_briefing": True, "page_content": "briefing remains prose"},
            )
            for identity in [*(UUID(int=index) for index in range(1, 68)), late]
        )
        await db.flush()
        # The old stored text must survive, even when today's HTML editor
        # would not allow an unescaped marker in a newly authored objective.
        await db.execute(text("UPDATE tasks SET objective = :objective WHERE id = :id"), {
            "id": task_id, "objective": authored,
        })
        await db.execute(text("ALTER TABLE public.tasks ADD COLUMN briefing_result JSONB"))
        await db.execute(text("UPDATE tasks SET briefing_result = jsonb_build_object('legacy', true) WHERE id = :id"),
                         {"id": task_id})
        await db.execute(text("""
            INSERT INTO memory_automation_jobs (id, kind, idempotency_key, payload)
            VALUES (:id, 'synthetic.neighbor', 'synthetic-unrelated-neighbor', CAST(:payload AS jsonb))
        """), {"id": neighbor, "payload": json.dumps({"briefing": authored})})
        before = await _execution_snapshot(db)

    transition = SchemaTransitionSet(removed_columns=frozenset({"tasks.briefing_result"}))
    # Differential proof with the reference implementation and exactly the
    # same IDs and payloads, then roll back before invoking the compiled path.
    async with committed_database() as db:
        transaction = await db.begin()
        await _purge_execution_preparation(db, transition)
        assert await _execution_preparation_is_purged(db, transition)
        expected = await _execution_snapshot(db)
        await transaction.rollback()

    assert (await execute({"removed_columns": ["harnesses.briefing_result"]}))["status"] == "skipped"
    async with committed_database.begin() as db:
        await db.execute(text("CREATE SCHEMA qualification"))
        await db.execute(text("CREATE SEQUENCE qualification.execution_snapshots_seen"))
        await db.execute(text("""
            CREATE FUNCTION qualification.fail_late_snapshot() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN
                PERFORM nextval('qualification.execution_snapshots_seen');
                IF OLD.id = 'ffffffff-ffff-ffff-ffff-ffffffffffff'::uuid THEN
                    RAISE EXCEPTION 'Synthetic late update failure' USING ERRCODE = '23514';
                END IF;
                RETURN NEW;
            END; $$
        """))
        await db.execute(text("""
            CREATE TRIGGER qualification_fail_late_snapshot BEFORE UPDATE OF data ON public.tasks
            FOR EACH ROW EXECUTE FUNCTION qualification.fail_late_snapshot()
        """))

    delta = {"removed_columns": ["tasks.briefing_result"]}
    failure = await execute(delta)
    assert failure["status"] == "failed"
    assert "normalize historical execution snapshot" in failure["message"]
    assert "SQLSTATE 23514" in failure["message"]
    async with committed_database.begin() as db:
        assert await db.scalar(text("SELECT last_value FROM qualification.execution_snapshots_seen")) > 64
        assert await _execution_snapshot(db) == before
        assert await db.scalar(text("SELECT status FROM dbadmin_actions WHERE key = :key"), {"key": action.key}) == "failed"
        await db.execute(text("DROP TRIGGER qualification_fail_late_snapshot ON public.tasks"))

    # The native journal retries the open obligation even without a new delta.
    assert (await execute({}))["status"] == "applied"
    assert (await execute({}))["status"] == "skipped"
    assert (await execute(delta))["status"] == "already_satisfied"
    async with committed_database() as db:
        assert await _execution_snapshot(db) == expected
        current_task = await db.get(Task, task_id)
        assert current_task.objective == authored and current_task.forced_route == "EXEC"
        assert (await db.get(LabEvaluationDataset, retained_id)).parameters == {"pipeline_policy": {"use_planner": True}}
        assert (await db.get(LLMInference, current_id)).replay_of_id is None
        assert await db.scalar(text("SELECT payload FROM memory_automation_jobs WHERE id = :id"), {"id": neighbor}) == {"briefing": authored}
        assert await db.scalar(text("SELECT briefing_result FROM tasks WHERE id = :id"), {"id": task_id}) == {"legacy": True}
