from app.memory.tests.document_fixtures import create_indexed_attachment
from app.document.schemas import DocumentPayload
from app.document.schemas import DocumentItemCreate
from app.document import resource_service as documents
from app.memory.tests.document_fixtures import create_document_reference, edit_document_reference
"""Observable coverage, relation recall and attachment enrichment contracts (#168)."""

from io import BytesIO
import hashlib

import pytest
from PIL import Image
from sqlalchemy import select

from app.memory import service, retrieval, document_structure
from app.document import document_attachment_service as attachments
from app.memory.attachment_description import record_attachment_description
from app.memory.document_structure import reconcile_document_structure, document_references
from app.memory.models import MemoryAutomationJob, MemoryItem, MemoryLink
from app.document import Document, DocumentAttachment
from app.memory.schemas import MemoryGraphRootsRequest, MemoryItemCreate, MemoryItemUpdate, MemoryPayload, MemoryRecallRequest
from app.document.schemas import DocumentGrantUpdate


async def document(agent, title, content="<p>Content</p>"):
    item, _ = await create_document_reference(DocumentItemCreate(
        owner_agent_id=agent.id, title=title, node_kind="document",
        media_type="text/html", payload=DocumentPayload(text=content),
    ))
    return item


def png():
    output = BytesIO()
    Image.new("RGB", (2, 2), "blue").save(output, format="PNG")
    return output.getvalue()


@pytest.mark.asyncio
@pytest.mark.parametrize("missing_content", ["binary_document", "registered_attachment"])
async def test_reconciliation_preserves_structure_when_managed_bytes_are_missing(db, agents, memory_storage, missing_content):
    from app.document.content import bind_binary_content
    from core.storage import StoredFile, file_path

    owner, _ = agents
    source = await document(owner, "Synthetic file references")
    attachment = await create_indexed_attachment(
        source.id, actor_agent_id=owner.id, name="synthetic.png", media_type="image/png", content=png(),
    )
    record = await db.get(DocumentAttachment, attachment.id)
    assert record is not None and record.memory_item_id is not None
    companion = await db.get(MemoryItem, record.memory_item_id)
    assert companion is not None
    edge_query = select(MemoryLink.id).where(
        MemoryLink.source_item_id == source.id,
        MemoryLink.target_item_id == companion.id,
        MemoryLink.relation_type == "has_attachment",
    )
    edge_id = await db.scalar(edge_query)
    assert edge_id is not None
    digest = companion.file_sha256
    assert digest == hashlib.sha256(png()).hexdigest()
    binary = None
    if missing_content == "binary_document":
        target = await document(owner, "Synthetic binary document")
        binary = await db.get(Document, target.id)
        await bind_binary_content(binary, attachment.id)
        binary.document_format = "example.binary"
    else:
        companion.file_sha256 = None
    await db.commit()
    file_path(attachment.id).unlink()

    await reconcile_document_structure()
    await db.commit()

    assert (await db.get(StoredFile, attachment.id)).sha256 == digest
    assert record.active and record.memory_item_id == companion.id
    assert companion.file_sha256 == digest
    assert await db.scalar(edge_query) == edge_id
    if binary is not None:
        assert binary.file_id == attachment.id


@pytest.mark.asyncio
@pytest.mark.parametrize("document_reference", [True, False])
async def test_attachment_companion_preserves_description_across_reconciliation_and_live_revocation(db, agents, memory_storage, monkeypatch, document_reference):
    from core import websocket
    owner, reader = agents
    source = await document(owner, "Album")
    attachment = await create_indexed_attachment(
        source.id, actor_agent_id=owner.id, name="landscape.png", media_type="image/png", content=png(),
    )
    row = await db.get(DocumentAttachment, attachment.id)
    assert row is not None
    companion_id = row.memory_item_id
    before = (await service.get_item(companion_id, agent_id=owner.id))[1]
    assert before == b""
    await documents.set_item_grant(source.id, reader.id, DocumentGrantUpdate(can_write=False), actor_agent_id=owner.id)
    if not document_reference:
        await db.delete(source)
        await db.commit()
        assert (await service.get_item(companion_id, agent_id=reader.id))[1] == before
    notifications = []

    async def emit(subject, action, data, *_args, **_kwargs):
        notifications.append((subject, action, data))

    monkeypatch.setattr(websocket, "emit", emit)
    uri = f"document://{source.id}/attachments/{attachment.id}"
    assert await record_attachment_description(uri, "Une montagne bleue.", agent_id=reader.id) == companion_id
    assert [(subject, action) for subject, action, _ in notifications] == [("memory", "update")]
    assert notifications[0][2]["id"] == str(companion_id)
    assert await db.scalar(select(MemoryAutomationJob.id).where(
        MemoryAutomationJob.kind == "semantic_index",
        MemoryAutomationJob.payload["item_id"].as_string() == str(companion_id),
    )) is not None
    await db.commit()
    described = await service.get_item(companion_id, agent_id=reader.id)
    revision = described[0].revision
    assert "montagne" in described[1].decode()
    assert described[0].node_kind == "attachment"
    for _ in range(3):
        await reconcile_document_structure()
        await db.commit()
    after = await service.get_item(companion_id, agent_id=reader.id)
    assert after[1] == described[1]
    assert after[0].revision == revision
    assert list(await db.scalars(select(DocumentAttachment.memory_item_id).where(DocumentAttachment.id == attachment.id))) == [companion_id]
    await documents.remove_item_grant(source.id, reader.id, actor_agent_id=owner.id)
    if not document_reference:
        reference = await db.get(MemoryItem, source.id)
        if reference is not None:
            await db.delete(reference)
            await db.commit()
    with pytest.raises(service.MemoryPermissionError):
        await service.get_item(companion_id, agent_id=reader.id)
    with pytest.raises(service.MemoryPermissionError):
        await record_attachment_description(uri, "Must not be stored", agent_id=reader.id)
    assert (await service.get_item(companion_id, agent_id=owner.id))[1] == described[1]
    await attachments.delete_document_attachment(source.id, attachment.id, actor_agent_id=owner.id)
    await reconcile_document_structure()
    await db.commit()
    with pytest.raises(service.MemoryPermissionError):
        await service.get_item(companion_id, agent_id=owner.id)
    assert (await db.get(DocumentAttachment, attachment.id)).memory_item_id == companion_id
    graph = await service.list_graph_roots(MemoryGraphRootsRequest(agent_id=owner.id))
    assert companion_id not in {node.id for node in graph.nodes}


@pytest.mark.asyncio
async def test_structural_links_are_idempotent_without_admitting_unrelated_search_results(db, agents, memory_storage):
    owner, reader = agents
    target = await document(owner, "Unrelated appendix", "<p>Different words entirely.</p>")
    anchor = await document(owner, "Kestrel dossier", f'<p><a href="document://{target.id}">Annexe</a></p>')
    isolated = await document(owner, "Isolated")
    link = await db.scalar(select(MemoryLink).where(MemoryLink.source_item_id == anchor.id, MemoryLink.target_item_id == target.id))
    assert link is not None
    identity = link.id
    for _ in range(3):
        await reconcile_document_structure()
        await db.commit()
    links = list(await db.scalars(select(MemoryLink).where(MemoryLink.source_item_id == anchor.id, MemoryLink.target_item_id == target.id)))
    assert [link.id for link in links] == [identity]
    assert links[0].confidence == 1
    result = await retrieval.recall_items(MemoryRecallRequest(agent_id=owner.id, query="Kestrel"))
    # A durable explicit link remains navigable, but is not evidence for Kestrel.
    assert target.id not in {hit.item.id for hit in result.hits}
    assert isolated.id not in {hit.item.id for hit in result.hits}
    await documents.set_item_grant(anchor.id, reader.id, DocumentGrantUpdate(can_write=False), actor_agent_id=owner.id)
    result = await retrieval.recall_items(MemoryRecallRequest(agent_id=reader.id, query="Kestrel"))
    assert {hit.item.id for hit in result.hits} == {anchor.id}
    await edit_document_reference(anchor.id, MemoryItemUpdate(expected_revision=anchor.revision, payload=MemoryPayload(text="<p>No reference</p>")), actor_agent_id=owner.id)
    result = await retrieval.recall_items(MemoryRecallRequest(agent_id=owner.id, query="Kestrel"))
    assert target.id not in {hit.item.id for hit in result.hits}


def test_explicit_reference_normalization_does_not_invent_documents():
    from uuid import uuid4
    doc, attachment, current_doc = uuid4(), uuid4(), uuid4()
    assert document_references(
        f'<a href="document://{doc}">One</a><a href="/memory/documents?document_id={doc}">Two</a>'
        f'<a href="/documents?document_id={current_doc}">Current</a>'
        f'<img src="document://{doc}/attachments/{attachment}"><p>document://{uuid4()}</p>'
        '<a href="https://outside.example/memory/documents?document_id=bad">External</a>'
    ) == {(doc, None), (doc, attachment), (current_doc, None)}


@pytest.mark.asyncio
async def test_personal_moves_preserve_content_links_without_reading_payload(db, agents, memory_storage, monkeypatch):
    from unittest.mock import AsyncMock

    from app.agent import AgentManagementScope
    from app.document import document_nesting, document_order, document_tags
    from app.document.schemas import DocumentOrderMove, DocumentOrderNode, DocumentTagWrite
    from core.storage import get_storage
    from core.user import UserModel

    owner, _ = agents
    human = UserModel(email="classification-links@example.test", hashed_password="unused", is_active=True)
    db.add(human)
    await db.flush()
    scope = AgentManagementScope(user_id=human.id, agent_ids=frozenset({owner.id}))
    folder = await document_tags.write_tag(human.id, DocumentTagWrite(name="Synthetic folder"))
    target = await document(owner, "Referenced appendix")
    source = await document(owner, "Movable report", f'<a href="document://{target.id}">Appendix</a>')
    await create_indexed_attachment(
        source.id, actor_agent_id=owner.id, name="synthetic.png", media_type="image/png", content=png(),
    )
    before = (source.revision, source.lock_version, source.content_hash)
    content_links = set(await db.scalars(select(MemoryLink.id).where(
        MemoryLink.source_item_id == source.id, MemoryLink.relation_type.in_(("references", "has_attachment")),
    )))
    assert len(content_links) == 2
    storage = get_storage("native")
    read = AsyncMock(wraps=storage.read)
    monkeypatch.setattr(storage, "read", read)

    async def check(*, in_folder):
        nonlocal folder
        await document_structure.sync_folder_structure(human.id)
        await document_structure.sync_document_classification(source.id)
        await db.commit()
        folder = await document_tags.require_tag(human.id, folder.id)
        read.assert_not_awaited()
        assert set(await db.scalars(select(MemoryLink.id).where(
            MemoryLink.source_item_id == source.id, MemoryLink.relation_type.in_(("references", "has_attachment")),
        ))) == content_links
        assert set(await db.scalars(select(MemoryLink.target_item_id).where(
            MemoryLink.source_item_id == source.id, MemoryLink.relation_type == "in_folder",
        ))) == ({folder.memory_item_id} if in_folder else set())

    await document_tags.assign_tag(scope, source.id, folder.id)
    await check(in_folder=True)
    await document_tags.move_document(scope, source.id, None)
    await check(in_folder=False)
    await document_order.reorder(scope, DocumentOrderMove(
        node=DocumentOrderNode(kind="document", id=source.id), parent_id=folder.id,
    ))
    await check(in_folder=True)
    await document_nesting.move(scope, source.id, target.id)
    await check(in_folder=False)
    await document_order.reorder(scope, DocumentOrderMove(node=DocumentOrderNode(kind="document", id=source.id)))
    await check(in_folder=False)
    await db.refresh(source)
    assert (source.revision, source.lock_version, source.content_hash) == before


@pytest.mark.asyncio
async def test_image_read_saves_real_attachment_description_and_never_reports_success_when_storage_fails(db, agents, memory_storage, monkeypatch):
    from unittest.mock import AsyncMock
    from app.image import mcp as image_mcp
    from app.services import RecoverableToolError
    from app.services.mcp_loader import McpToolContext

    owner, _ = agents
    source = await document(owner, "Gallery")
    attachment = await create_indexed_attachment(source.id, actor_agent_id=owner.id,
        name="sample.png", media_type="image/png", content=png())
    uri = f"document://{source.id}/attachments/{attachment.id}"
    monkeypatch.setattr(image_mcp, "_context_language", AsyncMock(return_value="fr"))
    vision = AsyncMock(return_value="Une forme bleue.")
    monkeypatch.setattr(image_mcp.image_service, "describe_image", vision)
    ctx = McpToolContext(agent_id=owner.id, runtime="internal")
    assert await image_mcp.describe_image(ctx, uri) == "Une forme bleue."
    row = await db.get(DocumentAttachment, attachment.id)
    memory_id, owner_id = row.memory_item_id, owner.id
    content = (await service.get_item(memory_id, agent_id=owner_id))[1]
    assert "forme bleue" in content.decode()
    vision.return_value = "Another description"
    assert await image_mcp.describe_image(ctx, uri) == "Une forme bleue."
    vision.assert_awaited_once()
    # Descriptions now persist with their revisions in SQL. Fail that durable
    # boundary rather than the retired filesystem write.
    monkeypatch.setattr(db, "commit", AsyncMock(side_effect=OSError("SQL storage unavailable")))
    with pytest.raises(RecoverableToolError):
        await image_mcp.describe_image(ctx, uri, prompt="Describe only the colors.")
    assert (await service.get_item(memory_id, agent_id=owner_id))[1] == content


@pytest.mark.asyncio
async def test_external_image_description_is_private_stable_and_mandatory(db, agents, memory_storage):
    owner, reader = agents
    uri = "nextcloud://Photos/photo.png"
    identity = await record_attachment_description(uri, "A first description", agent_id=owner.id)
    assert await record_attachment_description(uri, "An updated description", agent_id=owner.id) == identity
    assert "updated" in (await service.get_item(identity, agent_id=owner.id))[1].decode()
    with pytest.raises(service.MemoryPermissionError):
        await service.get_item(identity, agent_id=reader.id)
    assert await record_attachment_description(uri, "Their own observation", agent_id=reader.id) != identity


@pytest.mark.asyncio
async def test_folder_visibility_derives_recursively_from_documents_without_sharing(db, agents, memory_storage):
    from uuid import uuid4
    from app.agent import AgentManagementScope
    from app.document import document_tags
    from app.document.schemas import DocumentTagWrite
    from core.user import UserModel

    owner, reader = agents
    human = UserModel(email=f"structure-{uuid4()}@example.test", hashed_password="unused", is_active=True)
    db.add(human)
    await db.flush()
    scope = AgentManagementScope(user_id=human.id, agent_ids=frozenset({owner.id}))
    root = await document_tags.write_tag(human.id, DocumentTagWrite(name="ZephyrRoot"))
    child = await document_tags.write_tag(human.id, DocumentTagWrite(name="Child", parent_id=root.id))
    other = await document_tags.write_tag(human.id, DocumentTagWrite(name="Other"))
    source = await document(owner, "Remote appendix")
    secret = await document(owner, "Secret member")
    await document_tags.assign_tag(scope, source.id, child.id)
    await document_tags.assign_tag(scope, secret.id, child.id)
    await documents.set_item_grant(source.id, reader.id, DocumentGrantUpdate(can_write=False), actor_agent_id=owner.id)
    await document_structure.sync_folder_structure(human.id)
    await db.commit()
    root, child, other = [await document_tags.require_tag(human.id, tag.id) for tag in (root, child, other)]
    hits = await retrieval.recall_items(MemoryRecallRequest(agent_id=reader.id, query="ZephyrRoot", limit=20))
    # Folder ACL inheritance is preserved; an exact folder search no longer
    # promotes all descendants as relevant answers.
    assert {hit.item.id for hit in hits.hits} == {root.memory_item_id}
    assert (await service.get_item(source.id, agent_id=reader.id))[0].id == source.id
    # Multi-membership preserves identity; only ancestors of readable documents remain.
    await document_tags.assign_tag(scope, source.id, other.id)
    await document_tags.write_tag(human.id, DocumentTagWrite(name="Renamed", parent_id=other.id), child.id)
    await document_structure.sync_folder_structure(human.id)
    await db.commit()
    assert (await document_tags.require_tag(human.id, child.id)).memory_item_id == child.memory_item_id
    hits = await retrieval.recall_items(MemoryRecallRequest(agent_id=reader.id, query="ZephyrRoot", limit=20))
    assert not hits.hits
    await document_tags.remove_tag(human.id, child.id, confirmed=True)
    await document_structure.sync_folder_structure(human.id)
    await db.commit()
    assert await documents.document_record(source.id) is not None
    assert not list(await db.scalars(select(MemoryLink).where(MemoryLink.target_item_id == child.memory_item_id)))


@pytest.mark.asyncio
async def test_agent_sees_each_personal_tree_but_users_keep_their_own_classification(db, agents, memory_storage):
    from uuid import uuid4
    from app.agent import AgentManagementScope
    from app.document import document_tags
    from app.memory.access import effective_access, human_item_access
    from app.document.schemas import DocumentTagWrite
    from core.user import UserModel

    owner, reader = agents
    source = await document(owner, "Shared across trees")
    private = await document(owner, "Hidden sibling")
    await documents.set_item_grant(source.id, reader.id, DocumentGrantUpdate(can_write=False), actor_agent_id=owner.id)
    trees = []
    for _ in range(3):
        human = UserModel(email=f"tree-{uuid4()}@example.test", hashed_password="unused", is_active=True)
        db.add(human)
        await db.flush()
        scope = AgentManagementScope(user_id=human.id, agent_ids=frozenset({owner.id}))
        root = await document_tags.write_tag(human.id, DocumentTagWrite(name="Root"))
        child = await document_tags.write_tag(human.id, DocumentTagWrite(name="Child", parent_id=root.id))
        hidden = await document_tags.write_tag(human.id, DocumentTagWrite(name="Private sibling", parent_id=root.id))
        await document_tags.assign_tag(scope, source.id, child.id)
        await document_tags.assign_tag(scope, private.id, hidden.id)
        await document_structure.sync_folder_structure(human.id)
        await db.commit()
        root, child, hidden = [await document_tags.require_tag(human.id, tag.id) for tag in (root, child, hidden)]
        trees.append((human, root, child, hidden))
    for human, root, child, hidden in trees:
        assert {folder.id for folder in await document_tags.list_tags(human.id)} == {root.id, child.id, hidden.id}
        assert (await effective_access(await service.item_record(root.memory_item_id), reader.id)).can_read
        assert not (await effective_access(await service.item_record(hidden.memory_item_id), reader.id)).can_read
        other = next(user for user, *_ in trees if user.id != human.id)
        assert not (await human_item_access(await service.item_record(root.memory_item_id), other.id)).can_read
    graph = await service.list_graph_roots(MemoryGraphRootsRequest(agent_id=reader.id))
    assert {node.id for node in graph.nodes} == {source.id, *(folder.memory_item_id for _, root, child, _ in trees for folder in (root, child))}
    await documents.remove_item_grant(source.id, reader.id, actor_agent_id=owner.id)
    assert not (await service.list_graph_roots(MemoryGraphRootsRequest(agent_id=reader.id))).nodes


@pytest.mark.asyncio
async def test_hidden_intermediate_never_changes_visible_recall_or_graph_counts(db, agents, memory_storage):
    owner, reader = agents
    anchor = await document(owner, "ObsidianAnchor")
    destination = await document(owner, "Faraway")
    for item in (anchor, destination):
        await documents.set_item_grant(item.id, reader.id, DocumentGrantUpdate(can_write=False), actor_agent_id=owner.id)
    request = MemoryRecallRequest(agent_id=reader.id, query="ObsidianAnchor")
    before = await retrieval.recall_items(request)
    hidden = await document(owner, "Hidden bridge", f'<a href="document://{destination.id}">Continue</a>')
    await edit_document_reference(anchor.id, MemoryItemUpdate(expected_revision=anchor.revision,
        payload=MemoryPayload(text=f'<a href="document://{hidden.id}">Continue</a>')), actor_agent_id=owner.id)
    after = await retrieval.recall_items(request)
    assert [hit.item.id for hit in before.hits] == [hit.item.id for hit in after.hits] == [anchor.id]
    graph = await service.list_graph_roots(MemoryGraphRootsRequest(agent_id=reader.id))
    assert all(node.relation_count == 0 for node in graph.nodes)
    assert not graph.edges


@pytest.mark.asyncio
async def test_all_attachment_types_and_document_forget_remove_acquired_payloads(db, agents, memory_storage):
    from app.memory.models import MemoryRevision
    owner, _ = agents
    source = await document(owner, "Mixed files")
    files = []
    expected_hashes = {}
    for name, mime, payload in (("image.png", "image/png", png()), ("audio.ogg", "audio/ogg", b"audio"), ("report.pdf", "application/pdf", b"pdf")):
        files.append(await create_indexed_attachment(source.id, actor_agent_id=owner.id,
            name=name, media_type=mime, content=payload))
        expected_hashes[files[-1].id] = hashlib.sha256(payload).hexdigest()
    rows = list(await db.scalars(select(DocumentAttachment).where(DocumentAttachment.document_id == source.id)))
    assert len(rows) == 3
    from app.memory import memory_urls
    for row in rows:
        node = await db.get(MemoryItem, row.memory_item_id)
        assert node.file_sha256 == expected_hashes[row.id]
        assert node.primary_url == f"document://{source.id}/attachments/{row.id}"
        assert await memory_urls(node.id) == [node.primary_url]
        assert "resource_uri" not in node.metadata_
    companion_id = await record_attachment_description(f"document://{source.id}/attachments/{files[0].id}",
        "Forget this description too", agent_id=owner.id)
    resource = (await service.item_record(companion_id)).resource_id
    await documents.delete_document(source.id, actor_agent_id=owner.id)
    from app.memory.tests.document_fixtures import project_document
    await project_document(source.id)
    from app.memory.models import MemoryURL
    assert not await db.scalar(select(MemoryURL.id).where(
        MemoryURL.memory_node_id.in_([row.memory_item_id for row in rows]),
    ))
    forgotten_nodes = list(await db.scalars(select(MemoryItem).where(
        MemoryItem.id.in_([row.memory_item_id for row in rows]),
    ).execution_options(include_historized=True)))
    assert all(node.primary_url is None and node.file_sha256 is None for node in forgotten_nodes)
    assert await service.item_record(companion_id) is None
    assert not list(await db.scalars(select(MemoryRevision).where(MemoryRevision.item_id == companion_id)))
    assert not (memory_storage / resource).exists()
    await reconcile_document_structure()
    assert await service.item_record(companion_id) is None


@pytest.mark.asyncio
async def test_structure_inventory_and_replay_do_not_call_models_or_overwrite_manual_links(db, agents, memory_storage, monkeypatch):
    from unittest.mock import AsyncMock
    from app.llm import facade as llm
    from app.memory import embedding
    forbidden = AsyncMock(side_effect=AssertionError("Structural synchronization must never call a model"))
    monkeypatch.setattr(llm, "start_inference", forbidden)
    monkeypatch.setattr(llm, "run_text_inference", forbidden)
    monkeypatch.setattr(embedding, "embed_many", forbidden)
    owner, reader = agents
    target = await document(owner, "Appendix")
    anchor = await document(owner, "Root", f'<a href="document://{target.id}">Appendix</a>')
    isolated = await document(owner, "Isolated")
    edge = await db.scalar(select(MemoryLink).where(MemoryLink.source_item_id == anchor.id, MemoryLink.target_item_id == target.id))
    edge.projection_key = None
    edge.projection_version = None
    edge.confidence = 0.82
    await db.commit()
    for item in (target, anchor, isolated):
        await documents.set_item_grant(item.id, reader.id, DocumentGrantUpdate(can_write=False), actor_agent_id=owner.id)
    await edit_document_reference(anchor.id, MemoryItemUpdate(expected_revision=anchor.revision,
        payload=MemoryPayload(text="<p>Link removed</p>")), actor_agent_id=owner.id)
    for _ in range(3):
        await reconcile_document_structure()
        await db.commit()
    assert edge.deleted_at is None and edge.projection_key is None and edge.confidence == 0.82
    seen = []
    cursor = None
    while True:
        page = await service.list_graph_roots(MemoryGraphRootsRequest(agent_id=reader.id, limit=1, cursor=cursor))
        seen.extend(node.id for node in page.nodes)
        cursor = page.next_cursor
        if cursor is None:
            break
    assert set(seen) == {target.id, anchor.id, isolated.id}
    assert len(seen) == 3
    forbidden.assert_not_called()


@pytest.mark.asyncio
async def test_concurrent_repair_and_stale_dream_replay_use_current_source(inference_db, memory_storage):
    import asyncio
    from uuid import uuid4
    from app.agent.models import Agent, Title
    from app.dream.contracts import DreamClaim
    from app.dream.mechanisms.document_structure import document_structure_mechanism
    from app.memory.facade import reconcile_structure_subject
    from core.database import get_db_session

    db = inference_db
    title = Title(label=f"Structure {uuid4()}", gender="X")
    db.add(title)
    await db.flush()
    owner = Agent(title_id=title.id, first_name="Concurrent", last_name="Structure",
        code=f"structure-{uuid4().hex[:8]}", agent_driver="internal")
    db.add(owner)
    await db.flush()
    target = await document(owner, "Destination")
    source = await document(owner, "Source", f'<a href="document://{target.id}">Target</a>')
    attachment = await create_indexed_attachment(source.id, actor_agent_id=owner.id,
        name="photo.png", media_type="image/png", content=png())
    uri = f"document://{source.id}/attachments/{attachment.id}"
    source_id, owner_id = source.id, owner.id
    await db.commit()

    async def enrich():
        async with get_db_session():
            return await record_attachment_description(uri, "Concurrent description", agent_id=owner_id)

    identities = await asyncio.gather(enrich(), enrich(), enrich())
    assert len(set(identities)) == 1
    claim = DreamClaim(receipt_id=uuid4(), lease_token=uuid4(), subject_kind="document",
        subject_id=f"document:{source_id}:old", attempts=1, prepared_payload=None)
    prepared = await document_structure_mechanism.prepare(claim)
    await edit_document_reference(source_id, MemoryItemUpdate(expected_revision=source.revision,
        payload=MemoryPayload(text="<p>No target any more</p>")), actor_agent_id=owner_id)
    await document_structure_mechanism.apply(claim, prepared.payload)

    async def repair():
        async with get_db_session():
            return await reconcile_structure_subject("document", source_id)

    assert await asyncio.gather(repair(), repair()) == [1, 1]
    async with get_db_session() as check:
        assert not list(await check.scalars(select(MemoryLink).where(
            MemoryLink.source_item_id == source_id, MemoryLink.target_item_id == target.id,
        )))
        item, content, *_ = await service.get_item(identities[0], agent_id=owner_id)
        assert item.revision == 2
        assert b"Concurrent description" in content
