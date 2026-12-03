"""The compiled Dataset reconciler publishes eligibility, never a generated summary."""

from datetime import datetime, timezone
from hashlib import sha256
import json
from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.document import Document, DocumentRevision
from app.document.data.dbadmin import register_dbadmin
from app.document.data.models import Dataset
from app.memory.tests.conftest import committed_agents as committed_agents
from core.database import run_postgres_command
from core.database.native import NativePostgresError
from core.dbadmin import DbAdminRegistry
from core.dbadmin.datasource import DbAdminNativeReconciler
from core.native_runtime import RuntimeFeature, runtime_binary
from core.settings import settings
from core.util.resource_summary import needs_summary, normalize_source


KEY = "app.dataset.current_summaries"


async def _reconcile():
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    output = await run_postgres_command(binary, "dbadmin-run-native-data", {"key": KEY}, timeout=30)
    assert json.loads(output.splitlines()[-1]) == {"kind": "reconciler"}


async def _policy(db, minimum, changed):
    await db.execute(text("""
        INSERT INTO public.params(name,value) VALUES
            ('DREAM_RESOURCE_SUMMARY_MIN_CHARS',:minimum),
            ('DREAM_RESOURCE_SUMMARY_MIN_CHANGED_CHARS',:changed)
        ON CONFLICT(name) DO UPDATE SET value=EXCLUDED.value
    """), {"minimum": str(minimum), "changed": str(changed)})


def _dataset(owner, content, **fields):
    return Dataset(owner_agent_id=owner.id, title="Synthetic historical Data", content=content, **fields)


def _json(value):
    return json.dumps(value, ensure_ascii=False)


def _state(item):
    return (item.summary_pending, item.lock_version, item.updated_at, item.summary_content,
            item.summary_content_hash, item.summary_size_bytes, item.summary_resource_id)


@pytest.mark.asyncio
@pytest.mark.parametrize("minimum,changed,invalid_policy", [
    (1000, 100, False), (0, 1, False), pytest.param(1000, 100, True, id="invalid_persisted_policy"),
])
async def test_compiled_dataset_summary_policy_matches_python_and_does_not_overwrite_authored_content(
    dbadmin_db, committed_agents, minimum, changed, invalid_policy,
):
    db = dbadmin_db
    owner, _ = committed_agents
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    reconciler = next(item for item in registry.reconcilers if item.key == KEY)
    assert isinstance(reconciler, DbAdminNativeReconciler) and reconciler.required
    await _policy(db, "synthetic invalid integer" if invalid_policy else minimum, 0 if invalid_policy else changed)

    generated = "Generated synthetic summary"
    vectors = [
        (_json("é" * 998), None, False, ""),
        (_json("é" * 999), None, False, ""),
        (_json("é" * 1_101 + "京" * 99), _json("é" * 1_200), True, generated),
        (_json("é" * 1_100 + "京" * 100), _json("é" * 1_200), True, generated),
        (_json("é" * 100 + "A" + "é" * 998 + "B" + "é" * 102), _json("é" * 1_200), True, generated),
        (_json("é" * 1_200), None, True, generated),
        (_json("ç" * 1_200), None, False, "  \u00a0"),
        (_json("o" * 1_200), None, False, "Synthèse éditée manuellement"),
        (_json("o" * 1_200), None, False, "<p>&nbsp;</p>"),
        (_json("o" * 1_200), None, False, "<p><b>Résumé</b> conservé</p>"),
        (' {"z": [1.00, -0.0, -0, 1e-07, 1e20, 2.2250738585072014E-308],'
         ' "élève":1844674407370955161600001, "a":"\\u6771京" }',
         '{"a":"東京","z":[1.0,-0.0,0,1e-07,1e+20,2.2250738585072014e-308],"élève":1844674407370955161600001}',
         True, generated),
        (_json("bcdabcd ééabc " * 24), _json("cdabcdaa ééab " * 24), True, generated),
    ]
    expected = []
    for body, baseline, automatic, visible_summary in vectors:
        media = "text/html" if visible_summary.startswith("<") else "text/plain"
        summary_text = normalize_source(visible_summary, "html") if media == "text/html" else visible_summary.strip()
        needed = needs_summary(normalize_source(body, "json"), summary_present=bool(summary_text),
            generated=automatic, baseline=baseline, min_chars=minimum, min_changed_chars=changed)
        item = _dataset(owner, body, summary_content=visible_summary, summary_media_type=media,
            summary_generated=automatic, summary_source_text=baseline, summary_pending=not needed,
            summary_size_bytes=999, summary_content_hash="legacy", keywords=["authored"])
        db.add(item)
        expected.append((item, needed, visible_summary))

    storage_only = _dataset(owner, _json("w" * 1200), summary_pending=False, summary_size_bytes=23,
        summary_content_hash="legacy-file-digest", summary_resource_id=str(uuid4()))
    deleted = _dataset(owner, _json("w" * 1200), summary_pending=False, deleted_at=datetime.now(timezone.utc))
    text_document = Document(id=uuid4(), owner_agent_id=owner.id, title="Unrelated Text",
        document_format="text", provider_code="native", resource_id="", content="<p>Text only</p>", content_hash="source")
    db.add_all([storage_only, deleted, text_document])
    await db.flush()
    await db.execute(text("UPDATE public.documents SET summary_content=NULL WHERE id=:id"), {"id": storage_only.id})
    await db.commit()
    await db.refresh(storage_only)
    untouched = {item.id: _state(item) for item in (storage_only, deleted, text_document)}
    originals = {item.id: (item.share_id, item.owner_agent_id, item.summary_resource_id, item.lock_version)
                 for item, _, _ in expected}

    await _reconcile()
    first_pass = {}
    for item, needed, authored in expected:
        await db.refresh(item)
        first_pass[item.id] = _state(item)
        policy, agent, pointer, version = originals[item.id]
        assert item.summary_pending is needed and item.summary_content == authored
        assert item.summary_content_hash == sha256(authored.encode()).hexdigest()
        assert item.summary_size_bytes == len(authored.encode())
        if authored:
            assert item.summary_resource_id and item.summary_resource_id != pointer
        else:
            assert item.summary_resource_id == ""
        assert (item.share_id, item.owner_agent_id, item.revision, item.lock_version, item.keywords) == (
            policy, agent, 1, version + 1, ["authored"],
        )
        assert await db.scalar(select(DocumentRevision.id).where(DocumentRevision.document_id == item.id)) is None
    for item in (storage_only, deleted, text_document):
        # Core SELECT intentionally includes the historized witness.
        receipt = (await db.execute(text("""
            SELECT summary_pending,lock_version,updated_at,summary_content,summary_content_hash,
                   summary_size_bytes,summary_resource_id FROM public.documents WHERE id=:id
        """), {"id": item.id})).one()
        assert tuple(receipt) == untouched[item.id]

    await _reconcile()
    for item, _, _ in expected:
        await db.refresh(item)
        assert _state(item) == first_pass[item.id]


@pytest.mark.asyncio
async def test_invalid_dataset_source_rolls_back_earlier_repair_and_can_resume(dbadmin_db, committed_agents):
    db = dbadmin_db
    owner, _ = committed_agents
    first, last = sorted((uuid4(), uuid4()))
    material = _json("Termes synthétiques " * 70)
    good = _dataset(owner, material, id=first, summary_pending=False)
    damaged = _dataset(owner, "not valid JSON synthetic marker", id=last, summary_pending=False)
    db.add_all([good, damaged])
    await db.commit()
    before = _state(good), _state(damaged)
    with pytest.raises(NativePostgresError, match="summary source is not valid JSON") as error:
        await _reconcile()
    assert "synthetic marker" not in str(error.value)
    for item, state in zip((good, damaged), before, strict=True):
        await db.refresh(item)
        assert _state(item) == state

    damaged.content = material
    await db.commit()
    await _reconcile()
    for item in (good, damaged):
        await db.refresh(item)
        assert item.summary_pending and not item.summary_generated and item.summary_content == ""


@pytest.mark.asyncio
async def test_dataset_reconciler_observes_a_concurrent_owner_edit(
    dbadmin_db, committed_database, committed_agents, monkeypatch,
):
    db = dbadmin_db
    owner, _ = committed_agents
    item = _dataset(owner, _json("Termes synthétiques " * 70), summary_pending=True)
    db.add(item)
    await db.commit()
    original_version = item.lock_version
    source = "Summary written by the owner while rebuilding"

    async with committed_database.begin() as editor:
        await editor.execute(text("""
            UPDATE public.documents SET summary_content=:source, summary_media_type='text/plain',
                summary_generated=false, summary_pending=false, lock_version=lock_version+1
            WHERE id=:id AND owner_agent_id=:owner
        """), {"source": source, "id": item.id, "owner": owner.id})
        # The named SQL phase and PostgreSQL lock timeout prove that the
        # compiled owner tried to lock this row, rather than skipping it.
        with monkeypatch.context() as scoped:
            scoped.setattr(settings, "DB_LOCK_TIMEOUT_MS", 250)
            with pytest.raises(NativePostgresError, match="lock the next current Data Document summary batch: SQLSTATE 55P03"):
                await _reconcile()

    await _reconcile()
    await db.refresh(item)
    assert item.summary_content == source and not item.summary_pending and not item.summary_generated
    assert item.summary_content_hash == sha256(source.encode()).hexdigest()
    assert item.lock_version == original_version + 2 and item.revision == 1
