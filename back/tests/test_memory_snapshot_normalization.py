"""Schema cutover preserves content, permissions and resumable memory work."""

import json
from decimal import Decimal

import pytest
from sqlalchemy import select, text

from app.dream.models import DreamReceipt
from app.lab.models import LabEvaluationCase, LabEvaluationDataset
from app.memory.models import MemoryItem
from core import settings
from core.dbadmin import (
    DbAdminActionStatus, DbAdminPhase, DbAdminRegistry, DbAdminVerdict, SchemaTransitionSet, orchestrator,
)
from core.dbadmin.actions import run_actions
from core.dbadmin.models import DbAdminActionRecord
from core.dbadmin.registry import DbAdminNativeAction
from dbadmin_composition import register_dbadmin


_KEY = "app.memory.normalize_snapshots"
_CHECKSUM = "content-and-provenance-v1"


@pytest.fixture
def snapshot_registry(monkeypatch):
    declared = DbAdminRegistry()
    register_dbadmin(declared)
    action = next(item for item in declared.actions if item.key == _KEY)
    assert isinstance(action, DbAdminNativeAction)
    registry = DbAdminRegistry()
    registry.register_action(action)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    return registry


async def _introduce_legacy_schema(db):
    # Publish synthetic data before the DDL. Deferred URL FK events can
    # otherwise prevent ALTER TABLE in the fixture's write transaction.
    await db.commit()
    await db.execute(text("ALTER TABLE public.memory_items ADD COLUMN memory_type varchar(40)"))
    await db.commit()


async def _converge_twice(registry, *, status=DbAdminActionStatus.APPLIED):
    result = await orchestrator.synchronize_database(target_registry=registry)
    assert result.verdict is DbAdminVerdict.CONVERGED, result.issues
    assert [(action.key, action.status) for action in result.action_results] == [(_KEY, status)]
    replay = await orchestrator.synchronize_database(target_registry=registry)
    assert replay.verdict is DbAdminVerdict.CONVERGED and replay.action_results == ()


@pytest.mark.asyncio
async def test_snapshot_cutover_is_atomic_idempotent_and_preserves_authored_content(
    dbadmin_db, committed_database, snapshot_registry, monkeypatch,
):
    db = dbadmin_db
    item = MemoryItem(title="Synthetic preference", resource_id="synthetic/resource",
        content_hash="0" * 64, visibility="public", source_managed=True,
        managed_source_kind="synthetic", managed_source_ref="synthetic:preference", read_only=True, metadata_={
            "memory_type": "core", "confirmed": True, "temporal": {"month": 9},
        })
    receipt = DreamReceipt(mechanism_key="memory.extract_task", subject_kind="task",
        subject_id="synthetic-subject", prepared_payload={
            "operations": [{"action": "CREATE", "title": "Synthetic fact",
                            "content": "<p>Preserved source content</p>", "memory_type": "semantic"}],
            "result": '{"memories":[{"memory_id":"synthetic-memory","type":"social",'
                      '"excerpt":"Preserved excerpt","precise":9007199254740993.125}]}',
        })
    dataset = LabEvaluationDataset(name="Synthetic memory experiment", mechanism="memory_extraction",
        configuration={"schema": {"properties": {"memory_type": {"enum": ["core", "semantic"]},
                                                   "title": {"type": "string"},
                                                   "payload": {"type": "object", "default": {"memory_type": "core"},
                                                       "examples": [{"memory_type": "semantic"}],
                                                       "const": {"memoryTypes": ["social"]},
                                                       "enum": [{"memory_type": "working"}]}},
                                  "required": ["title", "memory_type"]},
                       "authored": "Discuss the memory_type identifier without rewriting this text."})
    db.add_all([item, receipt, dataset])
    await db.flush()
    await db.execute(text("""
        UPDATE public.memory_items SET metadata = metadata || jsonb_build_object('precise', 9007199254740993.125::numeric)
        WHERE id = :id
    """), {"id": item.id})
    await db.commit()
    current = await orchestrator.synchronize_database(target_registry=snapshot_registry)
    assert current.verdict is DbAdminVerdict.CONVERGED and current.action_results == ()
    await db.refresh(item)
    assert item.metadata_["memory_type"] == "core"
    await _introduce_legacy_schema(db)
    # The previous executable can leave this receipt before the Rust port.
    action_record = DbAdminActionRecord(
        key=_KEY, phase=DbAdminPhase.BEFORE_EXPAND.value, checksum=_CHECKSUM,
        status="failed", attempts=1, last_error="Synthetic failure from the released action",
    )
    db.add(action_record)
    await db.commit()
    # Dream is visited before Lab. Lock the Lab fixture after publishing both
    # rows, so an error in the middle must roll back earlier Dream edits.
    async with committed_database.begin() as blocker:
        await blocker.execute(text("SELECT id FROM public.lab_evaluation_datasets WHERE id = :id FOR UPDATE"),
                              {"id": dataset.id})
        with monkeypatch.context() as scoped:
            scoped.setattr(settings, "DB_LOCK_TIMEOUT_MS", 200)
            failed = await orchestrator.synchronize_database(target_registry=snapshot_registry)
    assert failed.verdict is not DbAdminVerdict.CONVERGED
    assert any(issue.object_name == _KEY and "55P03" in issue.message for issue in failed.issues)
    await db.refresh(action_record)
    assert (action_record.checksum, action_record.status, action_record.attempts) == (_CHECKSUM, "failed", 2)
    assert action_record.finished_at is None and "55P03" in (action_record.last_error or "")
    await db.refresh(receipt)
    assert receipt.prepared_payload["operations"][0]["memory_type"] == "semantic"
    assert await db.scalar(text("""SELECT EXISTS (SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'memory_items' AND column_name = 'memory_type')"""))
    await db.commit()

    # Dispatch with an empty delta to prove the open receipt alone is enough.
    # Atlas sees the existing column on the next sync and confirms data is ready.
    (applied,), issues = await run_actions(snapshot_registry, DbAdminPhase.BEFORE_EXPAND, SchemaTransitionSet())
    assert applied.status is DbAdminActionStatus.APPLIED and not issues
    await db.refresh(action_record)
    assert (action_record.checksum, action_record.status, action_record.attempts) == (_CHECKSUM, "applied", 3)
    assert action_record.finished_at is not None and action_record.last_error is None
    await _converge_twice(snapshot_registry, status=DbAdminActionStatus.ALREADY_SATISFIED)
    await db.refresh(action_record)
    assert action_record.attempts == 3
    await db.refresh(item)
    await db.refresh(receipt)
    await db.refresh(dataset)
    assert {key: value for key, value in item.metadata_.items() if key != "precise"} == {
        "confirmed": True, "temporal": {"month": 9},
    }
    assert await db.scalar(text("SELECT metadata->>'precise' FROM public.memory_items WHERE id = :id"),
                           {"id": item.id}) == "9007199254740993.125"
    assert (item.title, item.resource_id, item.content_hash, item.visibility) == (
        "Synthetic preference", "synthetic/resource", "0" * 64, "public",
    )
    assert receipt.prepared_payload["operations"] == [{"action": "CREATE", "title": "Synthetic fact",
                                                       "content": "<p>Preserved source content</p>"}]
    assert json.loads(receipt.prepared_payload["result"], parse_float=Decimal) == {"memories": [
        {"memory_id": "synthetic-memory", "excerpt": "Preserved excerpt",
         "precise": Decimal("9007199254740993.125")}]}
    assert dataset.configuration["schema"] == {
        "properties": {"title": {"type": "string"}, "payload": {
            "type": "object", "default": {"memory_type": "core"},
            "examples": [{"memory_type": "semantic"}], "const": {"memoryTypes": ["social"]},
            "enum": [{"memory_type": "working"}]}}, "required": ["title"],
    }
    assert dataset.configuration["authored"] == "Discuss the memory_type identifier without rewriting this text."
    assert await db.scalar(select(MemoryItem.id).where(MemoryItem.id == item.id)) == item.id
    assert not await db.scalar(text("""SELECT EXISTS (SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'memory_items' AND column_name = 'memory_type')"""))


@pytest.mark.asyncio
async def test_snapshot_cutover_preserves_json_content_keywords_and_other_lab_mechanisms(
    dbadmin_db, snapshot_registry,
):
    db = dbadmin_db
    authored = {"memory_type": "semantic", "excerpt": "Synthetic authored record",
                "type": "social", "values": ["memory_type", "memoryTypes"]}
    encoded = json.dumps(authored, indent=2)
    authored_schema = {"properties": {"memory_type": {"enum": ["core", "semantic"]}}}
    encoded_result = json.dumps({"memories": [authored]}, indent=2)
    item = MemoryItem(title="Synthetic JSON discussion", resource_id="synthetic/json",
        content_hash="1" * 64, keywords=["memory_type", "memoryTypes"],
        visibility="public", source_managed=True, managed_source_kind="synthetic",
        managed_source_ref="synthetic:json", read_only=True,
        metadata_={"memory_type": "semantic", "authored": authored, "schema": authored_schema})
    receipt = DreamReceipt(mechanism_key="memory.extract_task", subject_kind="task",
        subject_id="synthetic-json-subject", prepared_payload={
            "operations": [{"action": "CREATE", "title": "Synthetic JSON fact",
                            "content": encoded, "memory_type": "semantic"}],
        })
    memory_dataset = LabEvaluationDataset(name="Synthetic JSON memory input",
        mechanism="memory_extraction", configuration={"authored": encoded, "result": encoded_result})
    other_dataset = LabEvaluationDataset(name="Synthetic JSON dispatcher input",
        mechanism="dispatcher", configuration={"schema": {"properties": {
            "memory_type": {"enum": ["core", "semantic"]}}}})
    db.add_all([item, receipt, memory_dataset, other_dataset])
    await db.flush()
    cases = [LabEvaluationCase(dataset_id=dataset.id, name="Synthetic JSON case",
        input_data={"variable_value": authored, "context": {"existing_memories": [{
            "id": "synthetic-memory", "title": "Synthetic JSON fact", "content": encoded,
            "memory_type": "semantic"}]}},
        expected_output=authored, reference={"authored": encoded, "schema": authored_schema},
        source_capture={"input_data": {"context": {"existing_memories": [authored]}}})
        for dataset in (memory_dataset, other_dataset)]
    db.add_all(cases)
    await _introduce_legacy_schema(db)
    await _converge_twice(snapshot_registry)
    for record in (item, receipt, memory_dataset, other_dataset, *cases):
        await db.refresh(record)
    assert item.keywords == ["memory_type", "memoryTypes"]
    assert item.metadata_ == {"authored": authored, "schema": authored_schema}
    assert receipt.prepared_payload["operations"][0]["content"] == encoded
    assert "memory_type" not in receipt.prepared_payload["operations"][0]
    assert memory_dataset.configuration == {"authored": encoded, "result": encoded_result}
    assert other_dataset.configuration == {"schema": {"properties": {
        "memory_type": {"enum": ["core", "semantic"]}}}}
    for case in cases:
        expected_memory = {"id": "synthetic-memory", "title": "Synthetic JSON fact", "content": encoded}
        if case.dataset_id == other_dataset.id:
            expected_memory["memory_type"] = "semantic"
        assert case.input_data == {"variable_value": authored, "context": {"existing_memories": [expected_memory]}}
        assert case.expected_output == authored
        assert case.reference == {"authored": encoded, "schema": authored_schema}
        assert case.source_capture == {"input_data": {"context": {"existing_memories": [authored]}}}
