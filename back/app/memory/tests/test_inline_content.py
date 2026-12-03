from __future__ import annotations
from app.memory.tests.document_fixtures import finish_document_deletion
from app.document import resource_service as documents
from app.document.schemas import DocumentPayload, DocumentUpdate
from app.document.schemas import DocumentItemCreate
from app.memory.tests.document_fixtures import create_document_reference, edit_document_reference, edit_document_summary
"""Preserve native text bytes, history and transactions when moving into SQL."""

from hashlib import sha256
import json
from pathlib import Path
from uuid import UUID, uuid4

import pytest
from sqlalchemy import select, text

from app.memory import service
from app.memory.models import MemoryItem, MemoryRevision
from app.document import Document, DocumentRevision
from app.memory.schemas import MemoryItemCreate, MemoryItemUpdate, MemoryPayload
from core.database import run_postgres_command


async def run_inline_text_action(delta: dict[str, list[str]] | None = None) -> dict:
    return json.loads(await run_postgres_command(
        "/usr/local/bin/galaris-runtime", "dbadmin-run-native-action", {
            "key": "app.memory.inline_text_contents", "phase": "after_expand",
            "delta": delta if delta is not None else {"added_columns": ["documents.content"]},
        }, timeout=40,
    ))


@pytest.fixture
def native_text_files():
    paths: list[Path] = []

    def write(payload: bytes, *, managed: bool = False) -> tuple[str, Path]:
        reference = str(uuid4())
        root = Path("/data/files") / reference[:2] / reference[2:4] if managed else Path("/data/memory") / reference[:2]
        root.mkdir(parents=True, exist_ok=True)
        path = root / reference
        with path.open("xb") as file:
            file.write(payload)
        paths.append(path)
        return reference, path

    try:
        yield write
    finally:
        for path in paths:
            path.unlink(missing_ok=True)


@pytest.mark.asyncio
async def test_current_text_and_history_commit_restore_and_forget_without_native_files(db, agents, memory_storage):
    owner, _reader = agents
    owner_id = owner.id
    item, _ = await create_document_reference(DocumentItemCreate(owner_agent_id=owner_id,
        title="Synthetic inline document", node_kind="document", media_type="text/html",
        payload=DocumentPayload(text="<p>First synthetic version.</p>")))
    identity = item.id
    assert await db.scalar(select(Document.content).where(Document.id == identity)) == "<p>First synthetic version.</p>"
    assert not [p for p in memory_storage.rglob("*") if p.is_file()]
    await edit_document_reference(identity, MemoryItemUpdate(expected_revision=1,
        payload=MemoryPayload(text="<p>Second synthetic version.</p>")), actor_agent_id=owner_id)
    await edit_document_summary(identity, MemoryItemUpdate(expected_revision=2,
        payload=MemoryPayload(text="<p>Synthetic summary.</p>")), actor_agent_id=owner_id)
    db.expire_all()
    assert (await service.get_item(identity, agent_id=owner_id, revision=1))[1] == b"<p>First synthetic version.</p>"
    assert (await service.get_item(identity, agent_id=owner_id, memory_content=True))[1] == b"<p>Synthetic summary.</p>"
    assert (await service.get_item(identity, agent_id=owner_id, revision=2))[1] == b"<p>Second synthetic version.</p>"
    assert not [p for p in memory_storage.rglob("*") if p.is_file()]
    await documents.restore_document_content_revision(identity, 1, expected_revision=2, actor_agent_id=owner_id)
    assert (await service.get_item(identity, agent_id=owner_id))[1] == b"<p>First synthetic version.</p>"
    await finish_document_deletion(identity, actor_agent_id=owner_id)
    assert await db.scalar(text("SELECT content FROM documents WHERE id=:id"), {"id": identity}) == ""
    assert await db.scalar(text("SELECT content FROM memory_items WHERE id=:id"), {"id": identity}) == ""


@pytest.mark.asyncio
async def test_standalone_json_memory_keeps_its_exact_text_in_sql(db, agents, memory_storage):
    source = '{"approved":false, "note":null}\n'
    item, _ = await service.create_item(MemoryItemCreate(owner_agent_id=agents[0].id,
        title="Synthetic native JSON", content_type="json", media_type="application/json",
        payload=MemoryPayload(text=source)))
    assert await db.scalar(select(MemoryItem.memory_content).where(MemoryItem.id == item.id)) == source
    assert (await service.get_item(item.id, agent_id=agents[0].id))[1] == source.encode()
    assert not [path for path in memory_storage.rglob("*") if path.is_file()]


@pytest.mark.asyncio
async def test_migration_copies_all_owners_exactly_and_retains_sources_on_replay(
    dbadmin_db, committed_agents, memory_storage, native_text_files,
):
    db = dbadmin_db
    await db.execute(text("DROP TABLE IF EXISTS galaris_migration.memory_text_contents"))
    owner, _reader = committed_agents
    payload = "<p>Invented café 🧪</p>\r\n".encode()
    ref, source = native_text_files(payload)
    summary_ref, managed_source = native_text_files(payload, managed=True)
    await db.execute(text("""
        CREATE TABLE public.memory_summary_revisions (
            id uuid PRIMARY KEY, provider_code text NOT NULL, resource_id text NOT NULL,
            content_hash text NOT NULL, content text
        )
    """))
    await db.execute(text("""
        INSERT INTO public.memory_summary_revisions(id,provider_code,resource_id,content_hash)
        VALUES (gen_random_uuid(),'native',:ref,:digest)
    """), {"ref": summary_ref, "digest": sha256(payload).hexdigest()})
    item = MemoryItem(id=uuid4(), node_kind="memory", owner_agent_id=owner.id,
        title="Synthetic legacy document", provider_code="native", resource_id=ref,
        content_type="text", media_type="text/html", content_hash=sha256(payload).hexdigest(),
        size_bytes=len(payload), search_text="Invented", keywords=[], metadata_={})
    db.add(item)
    await db.flush()
    item.memory_resource_id = ref
    item.memory_content = None
    item.memory_content_hash = sha256(payload).hexdigest()
    db.add(MemoryRevision(item_id=item.id, revision=1, provider_code="native", resource_id=ref,
        content_hash=sha256(payload).hexdigest(), content_type="text", media_type="text/html",
        title=item.title, keywords=[], metadata_={}))
    db.add(Document(id=item.id, owner_agent_id=owner.id, title=item.title, provider_code="native", resource_id=ref,
        content=None, content_hash=sha256(payload).hexdigest(), summary_provider_code="native", summary_resource_id=ref,
        summary_content=None, summary_content_hash=sha256(payload).hexdigest()))
    await db.flush()
    db.add(DocumentRevision(document_id=item.id, revision=1, provider_code="native", resource_id=ref,
        content=None, content_hash=sha256(payload).hexdigest(), title=item.title, content_type="text", media_type="text/html"))
    identity, owner_id = item.id, owner.id
    await db.commit()
    assert (await run_inline_text_action({"added_columns": ["documents.title"]}))["status"] == "skipped"
    assert (await run_inline_text_action({"added_tables": ["documents"]}))["status"] == "applied"
    assert (await run_inline_text_action())["status"] == "already_satisfied"
    assert await db.scalar(text("SELECT count(*) FROM galaris_migration.memory_text_contents")) == 5
    assert source.read_bytes() == managed_source.read_bytes() == payload
    for table in ("memory_items", "documents", "memory_revisions", "document_revisions"):
        assert await db.scalar(text(f"SELECT convert_to(content, 'UTF8') FROM {table} WHERE resource_id=:ref"), {"ref": ref}) == payload
    assert await db.scalar(text("SELECT convert_to(content, 'UTF8') FROM memory_summary_revisions")) == payload
    await db.execute(text("UPDATE documents SET content='synthetic corruption' WHERE resource_id=:ref"), {"ref": ref})
    await db.commit()
    corrupted = await run_inline_text_action()
    assert corrupted["status"] == "failed" and "verification failed" in corrupted["message"]
    await db.execute(text("UPDATE documents SET content=:body WHERE resource_id=:ref"),
                     {"body": payload.decode(), "ref": ref})
    await db.commit()
    # A later legitimate revision must not make the immutable migration backup
    # overwrite new text or block a replay on another schema transition.
    await documents.update_item(identity, DocumentUpdate(expected_revision=1,
        payload=DocumentPayload(text="<p>New synthetic working version.</p>")), actor_agent_id=owner_id)
    assert (await run_inline_text_action({}))["status"] == "already_satisfied"
    assert (await documents.get_item(identity, agent_id=owner_id))[1] == b"<p>New synthetic working version.</p>"

    # Atlas can retire the summary source. Reopening its archive must still
    # validate the immutable bytes and must not silently repair damaged data.
    await db.execute(text("DROP TABLE public.memory_summary_revisions"))
    await db.execute(text("""
        UPDATE galaris_migration.memory_text_contents SET sha256 = repeat('0', 64)
        WHERE table_name = 'memory_summary_revisions'
    """))
    await db.commit()
    damaged = await run_inline_text_action()
    assert damaged["status"] == "failed" and "verification failed" in damaged["message"]
    assert await db.scalar(text("""
        SELECT sha256 FROM galaris_migration.memory_text_contents WHERE table_name = 'memory_summary_revisions'
    """)) == "0" * 64


@pytest.mark.asyncio
async def test_failed_inline_write_rolls_back_content_and_history_together(db, agents, memory_storage, monkeypatch):
    owner_id = agents[0].id
    item, _ = await create_document_reference(DocumentItemCreate(owner_agent_id=owner_id,
        title="Synthetic atomic document", node_kind="document", media_type="text/html",
        payload=DocumentPayload(text="<p>Retained synthetic version.</p>")))
    identity = item.id

    async def reject_commit():
        raise RuntimeError("synthetic commit failure")

    monkeypatch.setattr(db, "commit", reject_commit)
    with pytest.raises(RuntimeError, match="synthetic commit failure"):
        await edit_document_reference(identity, MemoryItemUpdate(expected_revision=1,
            payload=MemoryPayload(text="<p>Unpublished synthetic version.</p>")), actor_agent_id=owner_id)
    db.expire_all()
    current, payload, *_ = await service.get_item(identity, agent_id=owner_id)
    assert current.revision == 1
    assert payload == b"<p>Retained synthetic version.</p>"
    assert len((await documents.item_record(identity)).revisions) == 1
    assert not [path for path in memory_storage.rglob("*") if path.is_file()]


@pytest.mark.asyncio
@pytest.mark.parametrize("failure", ["missing", "checksum", "nul", "encoding", "symlink"])
async def test_bad_source_aborts_without_overwriting_or_deleting_it(
    dbadmin_db, committed_agents, native_text_files, failure,
):
    db = dbadmin_db
    await db.execute(text("DROP TABLE IF EXISTS galaris_migration.memory_text_contents"))
    payload = {"nul": b"kept\x00payload", "encoding": b"\xff\xfe", "symlink": b"earlier synthetic row"}.get(
        failure, b"original synthetic payload",
    )
    ref, source = native_text_files(payload)
    earlier_ref, earlier_path = native_text_files(b"earlier synthetic row")
    owner_id = committed_agents[0].id
    item = MemoryItem(id=UUID(int=(1 << 128) - 1), owner_agent_id=owner_id,
        node_kind="memory", provider_code="native",
        resource_id=ref, content_type="text", media_type="text/plain", title="Synthetic protected source",
        content_hash=sha256(payload).hexdigest(), size_bytes=len(payload), search_text="", keywords=[], metadata_={})
    earlier = MemoryItem(id=UUID(int=1), owner_agent_id=owner_id, node_kind="memory", provider_code="native",
        resource_id=earlier_ref, content_type="text", media_type="text/plain", title="Synthetic first in batch",
        content_hash=sha256(earlier_path.read_bytes()).hexdigest(), search_text="", keywords=[], metadata_={})
    db.add_all([earlier, item])
    await db.commit()
    if failure == "missing":
        source.unlink()
    elif failure == "checksum":
        source.write_bytes(b"changed synthetic source")
    elif failure == "symlink":
        source.unlink()
        source.symlink_to(earlier_path)
    before = source.read_bytes() if source.exists() else None
    receipt = await run_inline_text_action()
    assert receipt["status"] == "failed" and "migration sources were preserved" in receipt["message"]
    assert (source.read_bytes() if source.exists() else None) == before
    assert earlier_path.read_bytes() == b"earlier synthetic row"
    assert await db.scalar(text("SELECT content FROM memory_items WHERE resource_id=:ref"), {"ref": ref}) is None
    assert await db.scalar(text("SELECT content FROM memory_items WHERE resource_id=:ref"), {"ref": earlier_ref}) is None
    assert await db.scalar(text("SELECT to_regclass('galaris_migration.memory_text_contents') IS NULL"))

    if failure == "missing":
        # Restore the original bytes, then resume the existing action without
        # another schema transition. Both rows and their backups publish together.
        source.write_bytes(payload)
        assert (await run_inline_text_action({}))["status"] == "applied"
        assert (await run_inline_text_action({}))["status"] == "skipped"
        assert (await run_inline_text_action())["status"] == "already_satisfied"
        rows = (await db.execute(text("""
            SELECT target.resource_id, convert_to(target.content, 'UTF8'), backup.sha256
            FROM public.memory_items target
            JOIN galaris_migration.memory_text_contents backup ON
                backup.table_name = 'memory_items' AND backup.row_key = target.id
            WHERE target.resource_id IN (:first, :second)
        """), {"first": earlier_ref, "second": ref})).all()
        assert {key: (body, digest) for key, body, digest in rows} == {
            key: (blob, sha256(blob).hexdigest())
            for key, blob in ((earlier_ref, earlier_path.read_bytes()), (ref, payload))
        }
        assert source.read_bytes() == payload
