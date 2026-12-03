"""Source-owned summaries stay small, current and independent of Memory."""

import json
from hashlib import sha256
from types import SimpleNamespace
from unittest.mock import AsyncMock

import pytest
from sqlalchemy import func, select

from app.document import DocumentRevision, document_service, resource_service as documents
from app.document.schemas import DocumentPayload, DocumentUpdate
from app.document import resource_summaries as document_summaries
from app.dataset import service as datasets, resource_summaries as dataset_summaries
from app.dataset.models import DatasetRevision
from app.memory.models import MemoryItem
from app.memory.tests.conftest import agents as agents, memory_storage as memory_storage
from core.database import get_db
from core.params import runtime_settings
from core.util.resource_summary import change_percent, normalize_source, needs_summary
from app.document.tests.revision_helpers import revision_clock as revision_clock


@pytest.mark.asyncio
@pytest.mark.usefixtures("legacy_structured_output")
async def test_resource_summary_can_correct_invalid_structured_output(db, agents, memory_storage, monkeypatch, revision_clock):
    from pydantic_ai.messages import ModelResponse, ToolCallPart
    from pydantic_ai.models.function import FunctionModel
    from pydantic_ai.usage import RequestUsage
    from app.llm import legacy_inference, structured_service
    from app.dream.mechanisms.resource_summaries import document_summary_mechanism

    item = await create("document", agents[0], "Synthetic source. " * 100)
    await revision_clock.settle()
    requests = []

    def respond(messages, info):
        requests.append(messages)
        output = {"description": "", "keywords": []} if len(requests) == 1 else {
            "description": "Synthetic reference", "keywords": ["reference"]}
        return ModelResponse(parts=[ToolCallPart(info.output_tools[0].name, output)])

    model = FunctionModel(respond)
    monkeypatch.setattr(model, "count_tokens", AsyncMock(return_value=RequestUsage(input_tokens=100)))
    monkeypatch.setattr(legacy_inference, "build_model_for_llm", AsyncMock(return_value=model))
    monkeypatch.setattr(structured_service, "resolve_reasoning_effort", AsyncMock(return_value=None))
    monkeypatch.setattr("app.dream.mechanisms.resource_summaries.llm_service.get_profile_llm_for_agent_id",
        AsyncMock(return_value=SimpleNamespace(cost_per_input_token=0, cost_per_output_token=0)))
    claim = await document_summary_mechanism.claim_one()
    assert claim is not None
    prepared = await document_summary_mechanism.prepare(claim)
    assert len(requests) == 2
    assert prepared.payload["description"] == "Synthetic reference"
    assert await document_summary_mechanism.apply(claim, prepared.payload) == 1


def body(kind, text):
    return f"<p>{text}</p>" if kind == "document" else json.dumps(text)


async def create(kind, owner, text):
    if kind in {"document", "data"}:
        return await document_service.create_document(owner_agent_id=owner.id, title="Synthetic source",
            content=body(kind, text), task_id=None, document_format="data" if kind == "data" else "text")
    item = await datasets.create(owner.id, title="Synthetic source", content=body(kind, text))
    await get_db().commit()
    return item


async def write(kind, item, owner, text):
    if kind in {"document", "data"}:
        return await documents.update_item(item.id, DocumentUpdate(payload=DocumentPayload(text=body(kind, text)),
            expected_revision=item.revision), actor_agent_id=owner.id)
    result = await datasets.replace(item.id, owner.id, content=body(kind, text), expected_revision=item.revision)
    await get_db().commit()
    return result


def test_summary_policy_uses_strict_thresholds_and_ignores_presentation():
    from pydantic import ValidationError
    from app.dream.mechanisms.resource_summaries import ResourceSummary
    with pytest.raises(ValidationError):
        ResourceSummary(description=" ", keywords=[" "])
    assert not needs_summary("x" * 1000, summary_present=False, generated=False, baseline=None, min_chars=1000, min_changed_chars=100)
    assert needs_summary("x" * 1001, summary_present=False, generated=False, baseline=None, min_chars=1000, min_changed_chars=100)
    assert change_percent("a" * 1200, "a" * 900 + "b" * 300) == 25
    assert change_percent("a" * 1200, "a" * 100 + "b" + "a" * 998 + "b" + "a" * 100) < 1
    assert change_percent("a" * 1200, "a" * 100 + "b" + "a" * 1000 + "b" + "a" * 100) < 1
    assert not needs_summary("a" * 1101 + "b" * 99, summary_present=True, generated=True,
        baseline="a" * 1200, min_chars=1000, min_changed_chars=100)
    assert needs_summary("a" * 1100 + "b" * 100, summary_present=True, generated=True,
        baseline="a" * 1200, min_chars=1000, min_changed_chars=100)
    assert normalize_source('<p><strong>Useful</strong> text</p>', "html") == normalize_source('<div>Useful text</div>', "html")
    assert normalize_source('{ "b": 2, "a": 1 }', "json") == normalize_source('{"a":1,"b":2}', "json")


@pytest.mark.asyncio
@pytest.mark.parametrize("kind", ["document", "data", "dataset"])
async def test_summary_generation_and_cumulative_changes_preserve_content_history(db, agents, memory_storage, revision_clock, kind):
    owner, _ = agents
    port = document_summaries if kind == "document" else dataset_summaries
    item = await create(kind, owner, "a" * 1200)
    identity = item.id
    assert item.summary_pending
    await revision_clock.settle()
    assert await db.get(MemoryItem, identity) is None
    assert await port.apply(f"{identity}:{item.lock_version}", "Synthetic resource description", ["synthetic", "reference"])
    await db.commit()
    assert item.revision == 1 and not item.summary_pending
    assert item.summary_generated
    from app.document.summary_service import read_summary
    current = await read_summary(identity, actor=owner.id)
    summary = (current.payload.text or "").encode()
    assert summary and item.summary_size_bytes == len(summary)
    assert item.summary_content_hash == sha256(summary).hexdigest()
    baseline = item.summary_source_text
    item = await write(kind, item, owner, "a" * 1101 + "b" * 99)
    assert not item.summary_pending
    assert item.summary_source_text == baseline
    await revision_clock.settle()
    item = await write(kind, item, owner, "a" * 840 + "b" * 360)
    assert item.summary_pending
    await revision_clock.settle()
    stale = f"{identity}:{item.lock_version}"
    item = await write(kind, item, owner, "a" * 800 + "b" * 400)
    assert not await port.apply(stale, "Stale result must not overwrite current metadata", ["stale"])
    assert item.summary_pending and item.keywords == ["synthetic", "reference"]
    await revision_clock.settle()
    assert await port.apply(f"{identity}:{item.lock_version}", "Current description", ["current"])
    await db.commit()
    assert not item.summary_pending and item.revision == 4
    model = DocumentRevision if kind == "document" else DatasetRevision
    fk = model.document_id if kind == "document" else model.dataset_id
    assert await db.scalar(select(func.count()).select_from(model).where(fk == identity)) == 4
    assert await db.get(MemoryItem, identity) is None
    item = await write(kind, item, owner, "small again")
    assert not item.summary_pending


@pytest.mark.asyncio
@pytest.mark.parametrize("kind", ["document", "data", "dataset"])
async def test_small_resources_and_manual_summaries_do_not_trigger_dream(db, agents, memory_storage, kind):
    owner, other = agents
    item = await create(kind, owner, "small")
    assert not item.summary_pending
    from app.document.summary_service import read_summary
    assert (await read_summary(item.id, actor=owner.id)).payload.text == ""
    item = await write(kind, item, owner, "a" * 1500)
    assert item.summary_pending
    if kind in {"document", "data"}:
        edit = DocumentUpdate(payload=DocumentPayload(text="<p>Manual source description.</p>"),
            keywords=["manual"], expected_lock_version=item.lock_version)
        with pytest.raises(documents.DocumentPermissionError):
            await documents.update_summary(item.id, edit, actor_agent_id=other.id)
        await documents.update_summary(item.id, edit, actor_agent_id=owner.id)
        assert (await read_summary(item.id, actor=owner.id)).payload.text == "<p>Manual source description.</p>"
    else:
        with pytest.raises(datasets.DatasetNotFoundError):
            await datasets.metadata(item.id, other.id, expected_lock_version=item.lock_version,
                values={"summary_content": "Denied"})
        await datasets.metadata(item.id, owner.id, expected_lock_version=item.lock_version,
            values={"summary_content": "Manual source description.", "keywords": ["manual"]})
        await db.commit()
    assert not item.summary_pending and not item.summary_generated
    item = await write(kind, item, owner, "b" * 1500)
    assert not item.summary_pending and item.keywords == ["manual"]


@pytest.mark.asyncio
async def test_dream_reads_every_source_part_and_rejects_a_late_manual_edit(db, agents, memory_storage, monkeypatch, revision_clock):
    from app.dream.mechanisms import resource_summaries as mechanism
    from app.dream.contracts import DreamClaim
    from uuid import uuid4

    item = await create("document", agents[0], "a" * 48_000 + "Synthetic important final section")
    await revision_clock.settle()
    run = mechanism.document_summary_mechanism
    inference = AsyncMock(return_value=SimpleNamespace(output=mechanism.ResourceSummary(
        description="Synthetic reusable reference", keywords=["reference"]), cost=0.0))
    monkeypatch.setattr(mechanism, "run_structured", inference)
    monkeypatch.setattr(mechanism.llm_service, "get_profile_llm_for_agent_id", AsyncMock(return_value=SimpleNamespace()))
    claim = DreamClaim(receipt_id=uuid4(), lease_token=uuid4(), subject_kind="document",
        subject_id=f"{item.id}:{item.lock_version}", attempts=1, prepared_payload=None)
    prepared = await run.prepare(claim)
    assert any("Synthetic important final section" in call.kwargs["prompt"] for call in inference.await_args_list)
    await documents.update_summary(item.id, DocumentUpdate(payload=DocumentPayload(text="<p>Human description.</p>")),
        actor_agent_id=agents[0].id)
    assert await run.apply(claim, prepared.payload) == 0
    assert item.summary_content == "<p>Human description.</p>"


@pytest.mark.asyncio
@pytest.mark.parametrize("kind", ["document", "data", "dataset"])
async def test_dream_coalesces_pending_edits_and_rechecks_changed_policy(db, agents, memory_storage, monkeypatch, revision_clock, kind):
    from app.dream.mechanisms.resource_summaries import document_summary_mechanism, dataset_summary_mechanism, on_summary_policy_change
    owner = agents[0]
    item = await create(kind, owner, "a" * 600)
    assert not item.summary_pending
    monkeypatch.setattr(runtime_settings, "DREAM_RESOURCE_SUMMARY_MIN_CHARS", 500)
    await on_summary_policy_change("DREAM_RESOURCE_SUMMARY_MIN_CHARS", "500")
    await db.refresh(item)
    assert item.summary_pending
    item = await write(kind, item, owner, "a" * 650)
    item = await write(kind, item, owner, "a" * 700)
    mechanism = document_summary_mechanism if kind == "document" else dataset_summary_mechanism
    assert await mechanism.claim_one() is None
    await revision_clock.settle()
    claim = await mechanism.claim_one()
    assert claim is not None and claim.subject_id == f"{item.id}:{item.lock_version}"
    assert await mechanism.claim_one() is None


@pytest.mark.asyncio
@pytest.mark.parametrize("kind", ["document", "data", "dataset"])
async def test_summary_receipts_require_both_quiet_time_and_substantial_changes(db, agents, memory_storage, revision_clock, kind):
    from app.dream.mechanisms.resource_summaries import document_summary_mechanism, dataset_summary_mechanism
    from app.dream.models import DreamReceipt

    item = await create(kind, agents[0], "a" * 1200)
    port = document_summaries if kind == "document" else dataset_summaries
    mechanism = document_summary_mechanism if kind == "document" else dataset_summary_mechanism
    assert await mechanism.claim_one() is None
    await revision_clock.settle()
    assert await port.apply(f"{item.id}:{item.lock_version}", "Synthetic description", ["synthetic"])
    await db.commit()
    item = await write(kind, item, agents[0], "a" * 1101 + "b" * 99)
    await revision_clock.settle()
    assert await mechanism.claim_one() is None
    item = await write(kind, item, agents[0], "a" * 1100 + "b" * 100)
    assert await mechanism.claim_one() is None
    assert await db.scalar(select(func.count(DreamReceipt.id)).where(DreamReceipt.mechanism_key == mechanism.key)) == 0
    await revision_clock.settle()
    claim = await mechanism.claim_one()
    assert claim is not None
    assert await mechanism.claim_one() is None
    assert await db.scalar(select(func.count(DreamReceipt.id)).where(DreamReceipt.mechanism_key == mechanism.key)) == 1
