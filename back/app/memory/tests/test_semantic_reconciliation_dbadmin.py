"""Exercise the registered native semantic repair without starting an embedding worker."""

from datetime import datetime, timezone
from hashlib import sha256
import json
from uuid import UUID

import pytest
from sqlalchemy import text

from app.document import Document
from app.llm import LlmProfile, require_configured_embedding_model
from app.llm.provider_models import LLM, LLMProvider
from app.memory import semantic_index
from app.memory.models import MemoryItem
from core.database import NativePostgresError, run_postgres_command
from core.dbadmin import DbAdminRegistry
from core.dbadmin.datasource import DbAdminNativeReconciler
from core.native_runtime import RuntimeFeature, runtime_binary
from core.params import params_service
from modules import load_dbadmin_contributions


KEY = "app.memory.semantic_index"
START = 560_000


async def _native():
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    output = await run_postgres_command(binary, "dbadmin-run-native-data", {"key": KEY}, timeout=30)
    frames = [json.loads(line) for line in output.splitlines()]
    assert frames[-1] == {"kind": "reconciler"}
    return frames[:-1]


async def _select_fixture_profile(db, *, configured=False):
    provider = LLMProvider(name="Synthetic embedding endpoint", provider_type="mammouth",
        base_url="https://semantic-fixture.invalid///", is_active=True)
    db.add(provider)
    await db.flush()
    old = LLM(llm_provider_id=provider.id, code="mòdèle-fixture", llm_name="Vector 🚀",
        label="Synthetic original model", primary_capability="embedding")
    new = LLM(llm_provider_id=provider.id, code="replacement-fixture", llm_name="Replacement Vector",
        label="Synthetic replacement model", primary_capability="embedding")
    db.add_all([old, new])
    await db.flush()
    profile = LlmProfile(code="synthetic-semantic-profile", label="Synthetic semantic test",
        vector_llm_id=old.id if configured else None)
    db.add(profile)
    await db.flush()
    # Persist a Python-int-compatible spelling that an ASCII cast would reject.
    unicode_digits = str(profile.id).translate(str.maketrans("0123456789", "٠١٢٣٤٥٦٧٨٩"))
    await db.execute(text("INSERT INTO public.params(name,value) VALUES ('llm_profile_id', :profile) "
        "ON CONFLICT(name) DO UPDATE SET value=excluded.value"), {"profile": "_".join(unicode_digits)})
    await db.commit()
    await params_service.load_params()
    return profile, provider, old, new


def _item(owner, offset, **fields):
    defaults = dict(id=UUID(int=START + offset), owner_agent_id=owner.id, title="  Souvenir synthétique  ",
        memory_content_hash="synthetic-memory-digest", memory_media_type="text/plain", keywords=[" été ", "café"],
        memory_resource_id=f"synthetic-memory-{offset}", search_text="Synthetic visible text",
        updated_at=datetime(2026, 1, 2, tzinfo=timezone.utc), semantic_fingerprint="stale")
    return MemoryItem(**(defaults | fields))


def _document(item_id, owner, fmt):
    return Document(id=item_id, title="  Titre canonique  ", owner_agent_id=owner.id, document_format=fmt,
        provider_code="native", resource_id=f"synthetic-document-{fmt}", content_hash="synthetic-document-digest",
        summary_content_hash="synthetic-summary-digest", media_type="application/json" if fmt == "data" else "text/html",
        keywords=["shared outline"])


async def _jobs(db, items):
    return (await db.execute(text("""
        SELECT payload->>'item_id' AS item_id, payload->>'model_key' AS model_key, idempotency_key,
               payload, status, attempts, last_error, locked_at, xmin::text AS version
        FROM public.memory_automation_jobs WHERE kind='semantic_index' AND payload->>'item_id'=ANY(:items)
        ORDER BY item_id, model_key
    """), {"items": [str(item) for item in items]})).all()


async def _memory_rows(db, items):
    return (await db.execute(text("""
        SELECT id, semantic_fingerprint, updated_at, revision, lock_version, xmin::text AS version
        FROM public.memory_items WHERE id=ANY(:ids) ORDER BY id
    """), {"ids": items})).all()


@pytest.mark.asyncio
@pytest.mark.parametrize("runtime", ["native", "legacy"])
async def test_semantic_intents_follow_one_model_and_repair_only_incomplete_manifests(
        dbadmin_db, committed_agents, runtime, monkeypatch):
    db = dbadmin_db
    owner, _ = committed_agents
    profile, provider, old, new = await _select_fixture_profile(db)
    ordinary = [_item(owner, offset) for offset in range(1, 6)]
    document = _item(owner, 6, node_kind="document")
    other = [_item(owner, 7, node_kind="document"),
        _item(owner, 8, node_kind="folder", search_text="", source_managed=True, memory_read_only=True,
            managed_source_kind="folder", managed_source_ref="synthetic-folder"),
        _item(owner, 9, deleted_at=datetime(2026, 1, 3, tzinfo=timezone.utc))]
    db.add_all(ordinary + [document, *other, _document(document.id, owner, "text"),
        _document(other[0].id, owner, "data")])
    await db.commit()
    included = [item.id for item in [*ordinary, document]]
    item_ids = [*included, *(item.id for item in other)]
    original_rows = await _memory_rows(db, item_ids)

    async def forbidden(*_args, **_kwargs):
        raise AssertionError("DbAdmin publishes index intentions, never provider calls")

    monkeypatch.setattr(semantic_index, "embed_many", forbidden)

    async def repair():
        if runtime == "native":
            return await _native()
        return await semantic_index.reconcile_embedding_index(missing_only=True)

    if runtime == "native":
        registry = DbAdminRegistry()
        load_dbadmin_contributions(registry)
        ordered = [contribution.key for contribution in (*registry.datasets, *registry.reconcilers)]
        selected = next(contribution for contribution in registry.reconcilers if contribution.key == KEY)
        assert isinstance(selected, DbAdminNativeReconciler) and not selected.required
        for predecessor in ("app.llm.current_profile", "app.memory.source_projections", "app.memory.editorial_text",
                "app.memory.catalogue_descriptions"):
            assert predecessor in selected.depends_on and ordered.index(predecessor) < ordered.index(KEY)

    await repair()
    assert await _memory_rows(db, item_ids) == original_rows and not await _jobs(db, item_ids)
    profile.vector_llm_id = old.id
    await db.commit()
    old_identity = await require_configured_embedding_model()
    assert old_identity.base_url == "https://semantic-fixture.invalid/v1"
    await repair()
    snapshots = await _memory_rows(db, item_ids)
    expected_memory = semantic_index.semantic_fingerprint_values(content_hash="synthetic-memory-digest",
        title="Souvenir synthétique", keywords=["été", "café"], content_type="text", media_type="text/plain")
    expected_doc = semantic_index.semantic_fingerprint_values(content_hash="synthetic-document-digest",
        title="Titre canonique", keywords=["été", "café"], content_type="text", media_type="text/html",
        summary_hash="synthetic-summary-digest")
    assert [row.semantic_fingerprint for row in snapshots] == [expected_memory]*5 + [expected_doc] + ["stale"]*3
    assert [row[2:5] for row in snapshots] == [row[2:5] for row in original_rows]
    jobs = await _jobs(db, item_ids)
    assert len(jobs) == 6
    for row, item, fingerprint in zip(jobs, included, [expected_memory]*5 + [expected_doc], strict=True):
        expected_key = sha256(f"semantic_index:{item}:{fingerprint}:{old_identity.key}".encode()).hexdigest()
        assert row.idempotency_key == expected_key and row.payload == {"item_id": str(item),
            "source_fingerprint": fingerprint, "model_key": old_identity.key, "force": False}

    await db.execute(text("""
        INSERT INTO public.memory_embedding_manifests (item_id,source_fingerprint,model_key,
                index_version,dimensions,chunk_count,source_word_count,indexed_word_count)
          SELECT id,semantic_fingerprint,:model,6,2,1,1,1 FROM public.memory_items WHERE id=ANY(:items)
    """), {"model": old_identity.key, "items": included[:3]})
    await db.execute(text("""
        INSERT INTO public.memory_embedding_chunks (item_id,source_fingerprint,model_key,model_code,dimensions,
                chunk_index,text,embedding)
          SELECT item_id,source_fingerprint,model_key,'fixture',2,0,'synthetic',
                CASE WHEN item_id=:complete THEN '[1,0]' ELSE '[0,0]' END::public.vector
          FROM public.memory_embedding_manifests WHERE item_id=ANY(:items)
    """), {"complete": included[0], "items": included[:2]})
    for item, status in zip(included, ["success", "success", "success", "running", "error", "success"], strict=True):
        await db.execute(text("UPDATE public.memory_automation_jobs SET status=:status,attempts=4,"
            "last_error='Synthetic worker evidence', locked_at=now() WHERE payload->>'item_id'=:item"),
            {"status": status, "item": str(item)})
    await db.commit()
    await repair()
    repaired = await _jobs(db, item_ids)
    assert [(job.status, job.attempts) for job in repaired] == [
        ("success", 4), ("pending", 0), ("pending", 0), ("running", 4), ("error", 4), ("pending", 0)]
    assert all(job.last_error is None and job.locked_at is None for job in repaired if job.status == "pending")

    provider.api_key = "synthetic-unused-rotated-credential"
    await db.commit()
    assert (await require_configured_embedding_model()).key == old_identity.key
    await repair()
    assert await _jobs(db, item_ids) == repaired
    profile.vector_llm_id = new.id
    await db.commit()
    new_identity = await require_configured_embedding_model()
    assert new_identity.key != old_identity.key
    await repair()
    both = await _jobs(db, item_ids)
    assert [row for row in both if row.model_key == old_identity.key] == repaired
    assert [(row.item_id, row.status) for row in both if row.model_key == new_identity.key] == [
        (str(item), "pending") for item in included]
    assert await _memory_rows(db, item_ids) == snapshots
    await repair()
    assert await _jobs(db, item_ids) == both


@pytest.mark.asyncio
async def test_native_semantic_repair_preserves_committed_pages_and_rolls_back_the_failed_page(dbadmin_db, committed_agents):
    db = dbadmin_db
    owner, _ = committed_agents
    await _select_fixture_profile(db, configured=True)
    items = [_item(owner, offset) for offset in range(1, 253)]
    db.add_all(items)
    await db.flush()
    ids = [item.id for item in items]
    await db.execute(text("""
        CREATE FUNCTION public.reject_synthetic_semantic_page() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            IF NEW.payload->>'item_id'=TG_ARGV[0] THEN
                RAISE SQLSTATE 'P7601' USING MESSAGE='synthetic confidential witness';
            END IF;
            RETURN NEW;
        END; $$
    """))
    # The UUID is a constant generated solely by this fixture.
    await db.execute(text(f"CREATE TRIGGER reject_semantic_page BEFORE INSERT ON public.memory_automation_jobs "
        f"FOR EACH ROW EXECUTE FUNCTION public.reject_synthetic_semantic_page('{ids[250]}')"))
    await db.commit()
    before = await _memory_rows(db, ids)
    with pytest.raises(NativePostgresError, match="queue the missing Memory semantic projections: SQLSTATE P7601") as fault:
        await _native()
    assert "confidential witness" not in str(fault.value)
    partial = await _memory_rows(db, ids)
    assert all(row.semantic_fingerprint != "stale" for row in partial[:250])
    assert partial[250:] == before[250:]
    committed_jobs = await _jobs(db, ids)
    assert [job.item_id for job in committed_jobs] == [str(item) for item in ids[:250]]
    await db.execute(text("DROP TRIGGER reject_semantic_page ON public.memory_automation_jobs"))
    await db.execute(text("DROP FUNCTION public.reject_synthetic_semantic_page()"))
    await db.commit()
    assert await _native() == [{"kind": "progress"}, {"kind": "progress"}]
    final = await _jobs(db, ids)
    assert final[:250] == committed_jobs and len(final) == 252
    assert (await _memory_rows(db, ids))[:250] == partial[:250]
    await _native()
    assert await _jobs(db, ids) == final
