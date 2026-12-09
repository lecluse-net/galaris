"""The final separation supersedes the old intermediate Document/Memory split."""

from hashlib import sha256
from uuid import uuid4

import pytest
from sqlalchemy import text

from app.document.independence import backup, backup_complete, transfer
from core.dbadmin import SchemaTransitionSet

from .independence_fixtures import old_schema


@pytest.mark.asyncio
@pytest.mark.parametrize("failure", ["archive-corruption", "source-edit"])
async def test_preservation_refuses_corruption_and_edits_without_replacing_sources(committed_database, failure):
    async with committed_database() as session:
        expected = await old_schema(session)
        await backup(session, SchemaTransitionSet())
        await session.commit()
        assert await backup_complete(session, SchemaTransitionSet())
        await backup(session, SchemaTransitionSet())
        if failure == "archive-corruption":
            await session.execute(text("UPDATE galaris_migration.document_independence_rows SET snapshot=snapshot || '{\"content\":\"damaged\"}'::jsonb WHERE source='memory_items' AND identity=:id"), {"id": expected["id"]})
            assert not await backup_complete(session, SchemaTransitionSet())
            with pytest.raises(RuntimeError, match="archive integrity"):
                await backup(session, SchemaTransitionSet())
        else:
            await session.execute(text("UPDATE memory_items SET lock_version=lock_version+1 WHERE id=:id"), {"id": expected["id"]})
            with pytest.raises(RuntimeError, match="source changed"):
                await transfer(session, SchemaTransitionSet())
        assert await session.scalar(text("SELECT resource_id FROM memory_items WHERE id=:id"), {"id": expected["id"]}) == expected["summary_pointer"]


@pytest.mark.asyncio
async def test_memory_text_rebuild_preserves_orphan_document_references(db, agents, memory_storage):
    from app.memory.models import MemoryItem
    from app.memory.html_migration import rebuild_html_text

    common = dict(owner_agent_id=agents[0].id, memory_provider_code="native",
        memory_content_type="text", memory_media_type="text/html", memory_content_profile_version=1,
        memory_content_hash=sha256(b"synthetic").hexdigest(), memory_size_bytes=0, search_text="")
    reference = MemoryItem(id=uuid4(), node_kind="document", memory_resource_id="", memory_content=None,
        search_title="Synthetic retained reference", **common)
    private = MemoryItem(id=uuid4(), node_kind="memory", memory_resource_id=str(uuid4()),
        memory_content="<p>Synthetic private text</p>", search_title="Synthetic private memory", **common)
    db.add_all([reference, private])
    await db.flush()
    await rebuild_html_text(db)
    assert private.search_text == "Synthetic private text"
    assert private.metadata_["html_text_version"] == 1
    assert reference.memory_content is None and reference.memory_resource_id == ""
    assert "html_text_version" not in reference.metadata_
