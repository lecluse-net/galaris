"""Native DbAdmin replays the Document graph without moving payloads or access."""

from datetime import datetime, timezone
from hashlib import sha256
import json
from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.document import Document, DocumentAttachment, DocumentRevision, DocumentTag, DocumentTagAssignment
from app.memory import service
from app.memory.models import MemoryItem, MemoryLink, MemoryRevision
from app.share import ShareGrant
from core.database import run_postgres_command
from core.database.native import NativePostgresError
from core.dbadmin import DbAdminRegistry
from core.dbadmin.datasource import DbAdminNativeReconciler
from core.native_runtime import RuntimeFeature, runtime_binary
from core.settings import settings
from modules import load_dbadmin_contributions
from tests.native_storage import native_storage_mounts as native_storage_mounts


KEY = "app.memory.document_structure"
PROJECTION = "memory.document_structure"


def _document(identity, owner, body="<p>Synthetic source</p>", **fields):
    return Document(id=identity, owner_agent_id=owner.id, title="Synthetic historical Document", document_format="text",
        provider_code="native", resource_id=str(uuid4()), content=body, content_hash=sha256(body.encode()).hexdigest(),
        size_bytes=len(body.encode()), search_text="Synthetic source", **fields)


def _memory(identity, owner, *, kind="memory", body="", **fields):
    return MemoryItem(id=identity, owner_agent_id=owner.id, node_kind=kind, search_title="Synthetic Memory companion",
        memory_provider_code="native", memory_resource_id=str(uuid4()), memory_content=body, memory_content_type="text",
        memory_media_type="text/html", memory_content_profile_version=1, memory_content_hash=sha256(body.encode()).hexdigest(),
        memory_size_bytes=len(body.encode()), search_text="Authored description" if body else "", **fields)


def _entry(identity, name, content):
    return {"id": str(identity), "name": name, "media_type": "application/octet-stream", "size_bytes": len(content),
            "created_at": "2026-01-02T03:04:05Z"}


def _stage(mounts, identity, content):
    identifier = str(identity)
    path = mounts.managed / identifier[:2] / identifier[2:4] / identifier
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content)
    return path


async def _reconcile(file_root):
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    result = await run_postgres_command(binary, "dbadmin-run-native-data", {"key": KEY, "file_root": str(file_root)}, timeout=30)
    assert json.loads(result.splitlines()[-1]) == {"kind": "reconciler"}


async def _live_projection_edges(db, ids):
    return {(row.source_item_id, row.target_item_id, row.relation_type): row.id for row in await db.scalars(
        select(MemoryLink).where(MemoryLink.source_item_id.in_(ids), MemoryLink.projection_key == PROJECTION))}


@pytest.mark.asyncio
@pytest.mark.parametrize("source_path", ["inline", "historical_revision"])
async def test_native_document_structure_repairs_forward_links_and_keeps_source_owned_access(
    dbadmin_db, committed_agents, native_storage_mounts, source_path,
):
    db = dbadmin_db
    owner, peer = committed_agents
    anchor_id, target_id = sorted((uuid4(), uuid4()))
    unrelated_id = uuid4()
    attached, retained, archived = uuid4(), uuid4(), uuid4()
    payload, archive_payload = b"synthetic attached bytes", b"synthetic retained bytes"
    active_file = _stage(native_storage_mounts, attached, payload)
    retained_file = _stage(native_storage_mounts, archived, archive_payload)
    authored = "<p>Authored description stays intact.</p>"
    html = (
        f'<p><a href="document://{target_id}">Private appendix</a></p>'
        f'<img src="/documents?document_id={target_id}&amp;attachment_id={attached}">'
        f'<script>const text = `<a href="document://{unrelated_id}">not a link</a>`;</script>'
        f'<p>document://{unrelated_id}</p>'
    )
    anchor = _document(anchor_id, owner, html)
    target = _document(target_id, owner, metadata_={"document_attachments": [_entry(attached, "Recovered.bin", payload)],
        "retained_document_attachments": [_entry(archived, "Retained.bin", archive_payload)]})
    unrelated = _document(unrelated_id, peer)
    companion = _memory(retained, owner, kind="attachment", body=authored, source_managed=True, memory_read_only=True,
        deletion_protected=True, managed_source_kind="attachment", managed_source_ref=str(attached),
        metadata_={"authored": True, "resource_media_type": "obsolete"})
    parent = DocumentTag(user_id=owner.user_id, name="Synthetic root")
    child = DocumentTag(user_id=owner.user_id, name="Synthetic child")
    db.add_all([anchor, target, unrelated, companion, parent, child])
    await db.flush()
    if source_path == "historical_revision":
        db.add(DocumentRevision(document_id=anchor_id, revision=1, provider_code="native", resource_id=anchor.resource_id,
            content=html, content_hash=anchor.content_hash, content_type="text", media_type="text/html", title=anchor.title))
        anchor.content = None
    child.parent_id = parent.id
    db.add_all([DocumentTagAssignment(document_id=anchor_id, tag_id=child.id, position=1),
                DocumentAttachment(id=attached, document_id=target_id, memory_item_id=retained, active=False),
                ShareGrant(share_id=anchor.share_id, agent_id=peer.id, can_write=False),
                MemoryRevision(item_id=retained, revision=1, provider_code="native", resource_id=companion.resource_id,
                    content=authored, content_hash=companion.content_hash, content_type="text", media_type="text/html",
                    content_profile_version=1, title="Synthetic immutable description")])
    await db.commit()
    registry = DbAdminRegistry()
    load_dbadmin_contributions(registry)
    registered = next(entry for entry in registry.reconcilers if entry.key == KEY)
    assert isinstance(registered, DbAdminNativeReconciler) and registered.depends_on == ("app.memory.editorial_text",)

    await _reconcile(native_storage_mounts.managed)
    for row in (companion, parent, child):
        await db.refresh(row)
    old_uri = f"document://{target_id}/attachments/{attached}"
    assert companion.memory_content == authored and companion.memory_revision == 1
    assert companion.primary_url == old_uri and companion.file_sha256 == sha256(payload).hexdigest()
    assert companion.metadata_ == {"authored": True}
    archived_record = await db.get(DocumentAttachment, archived)
    assert archived_record is not None and not archived_record.active
    archived_node = await db.get(MemoryItem, archived_record.memory_item_id)
    assert archived_node is not None and archived_node.file_sha256 == sha256(archive_payload).hexdigest()
    assert archived_node.primary_url is None
    placeholders = [archived_node.id, parent.memory_item_id, child.memory_item_id]
    placeholder_state = text(
        "SELECT id, metadata->>'html_text_version', xmin::text FROM public.memory_items"
        " WHERE id=ANY(:ids) ORDER BY id"
    )
    initialized = (await db.execute(placeholder_state, {"ids": placeholders})).all()
    assert len(initialized) == 3 and all(marker == "1" for _, marker, _ in initialized)
    for source in (anchor, target):
        root = await db.get(MemoryItem, source.id)
        assert root is not None and root.node_kind == "document" and root.memory_content == ""
        assert root.metadata_["document_source_revision"] == source.revision
    edges = await _live_projection_edges(db, [anchor_id, target_id, parent.memory_item_id, child.memory_item_id])
    assert set(edges) == {(anchor_id, target_id, "references"), (anchor_id, retained, "uses_attachment"),
                          (target_id, retained, "has_attachment"), (anchor_id, child.memory_item_id, "in_folder"),
                          (parent.memory_item_id, child.memory_item_id, "parent_of")}
    with pytest.raises(service.MemoryPermissionError):
        await service.get_item(retained, agent_id=peer.id)
    assert (await service.get_item(retained, agent_id=owner.id))[1] == authored.encode()

    await db.commit()
    await _reconcile(native_storage_mounts.managed)
    assert (await db.execute(placeholder_state, {"ids": placeholders})).all() == initialized
    assert await _live_projection_edges(db, [anchor_id, target_id, parent.memory_item_id, child.memory_item_id]) == edges
    # The canonical sharing step can advance a source's optimistic lock.
    # A real editor would reload that version before editing the source.
    for source in (anchor, target, child):
        await db.refresh(source)
    manual = await db.get(MemoryLink, edges[(anchor_id, target_id, "references")])
    manual.projection_key = manual.projection_version = None
    manual.confidence = .75
    anchor.content = "<p>Source no longer contains any explicit graph link</p>"
    anchor.content_hash = sha256(anchor.content.encode()).hexdigest()
    child.deleted_at = datetime.now(timezone.utc)
    target.metadata_ = {"document_attachments": [], "retained_document_attachments": [
        _entry(attached, "Recovered.bin", payload), _entry(archived, "Retained.bin", archive_payload),
    ]}
    await db.commit()

    await _reconcile(native_storage_mounts.managed)
    await db.refresh(manual)
    await db.refresh(companion)
    assert manual.deleted_at is None and manual.projection_key is None and manual.confidence == .75
    assert companion.memory_content == authored and companion.primary_url is None
    assert not await _live_projection_edges(db, [anchor_id, target_id, parent.memory_item_id, child.memory_item_id])
    assert await db.scalar(text("SELECT id FROM memory_urls WHERE memory_node_id=:node AND url=:url"),
                           {"node": retained, "url": old_uri}) is not None
    assert list(await db.scalars(select(MemoryRevision.content).where(MemoryRevision.item_id == retained))) == [authored]
    assert active_file.read_bytes() == payload and retained_file.read_bytes() == archive_payload


@pytest.mark.asyncio
async def test_native_document_structure_rolls_back_after_a_missing_attachment_then_replays(
    dbadmin_db, committed_agents, native_storage_mounts,
):
    db = dbadmin_db
    owner, _ = committed_agents
    document_id, attachment = uuid4(), uuid4()
    file_bytes = b"synthetic missing legacy file"
    doc = _document(document_id, owner, metadata_={"document_attachments": [_entry(attachment, "Missing.bin", file_bytes)]})
    folder = DocumentTag(user_id=owner.user_id, name="Synthetic rollback classification")
    db.add_all([doc, folder])
    await db.commit()

    with pytest.raises(NativePostgresError, match="Missing native attachment bytes") as error:
        await _reconcile(native_storage_mounts.managed)
    assert str(attachment) not in str(error.value)
    await db.refresh(folder)
    assert folder.memory_item_id is None and await db.get(MemoryItem, document_id) is None
    assert await db.get(DocumentAttachment, attachment) is None
    assert not await db.scalar(text("SELECT id FROM memory_automation_jobs WHERE kind='semantic_index' AND payload->>'item_id'=:id"),
                               {"id": str(document_id)})
    _stage(native_storage_mounts, attachment, file_bytes)
    await db.commit()
    await _reconcile(native_storage_mounts.managed)
    await db.refresh(folder)
    assert folder.memory_item_id is not None and await db.get(MemoryItem, document_id) is not None
    assert (await db.get(DocumentAttachment, attachment)).active


@pytest.mark.asyncio
async def test_native_document_structure_keeps_the_current_owner_lock_and_refuses_unrelated_memory(
    dbadmin_db, committed_database, committed_agents, native_storage_mounts, monkeypatch,
):
    db = dbadmin_db
    owner, peer = committed_agents
    document_id, attachment_id = uuid4(), uuid4()
    stranger = _memory(uuid4(), peer, body="<p>Unrelated personal body</p>")
    item = _document(document_id, owner, metadata_={"document_attachments": [
        _entry(attachment_id, "Synthetic mismatched attachment", b"fixtures"),
    ]})
    db.add_all([item, stranger])
    await db.flush()
    db.add(DocumentAttachment(id=attachment_id, document_id=document_id, memory_item_id=stranger.id, active=True))
    await db.commit()

    async with committed_database.begin() as editor:
        await editor.execute(text("SELECT id FROM public.documents WHERE id=:id FOR UPDATE"), {"id": document_id})
        with monkeypatch.context() as scoped:
            scoped.setattr(settings, "DB_LOCK_TIMEOUT_MS", 250)
            with pytest.raises(NativePostgresError, match="lock the next current Document structure page: SQLSTATE 55P03"):
                await _reconcile(native_storage_mounts.managed)
    with pytest.raises(NativePostgresError, match="different Memory owner or unrelated source"):
        await _reconcile(native_storage_mounts.managed)
    await db.refresh(stranger)
    assert stranger.owner_agent_id == peer.id and stranger.memory_content == "<p>Unrelated personal body</p>"
    assert await db.get(MemoryItem, document_id) is None
