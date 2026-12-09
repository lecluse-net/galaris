"""The current HTML survives the Document-to-Goal contraction atomically."""
from uuid import uuid4

import pytest
import pytest_asyncio
from sqlalchemy import text

from app.goal.dbadmin import content_complete, needs_content, transfer_content
from core.dbadmin import SchemaTransitionSet


@pytest_asyncio.fixture
async def legacy_content(db):
    # PostgreSQL temporary tables shadow only these tests' synthetic sources.
    await db.execute(text("""CREATE TEMP TABLE goals (
        id uuid PRIMARY KEY, description_document_id uuid, tracking_document_id uuid,
        description text) ON COMMIT PRESERVE ROWS"""))
    await db.execute(text("""CREATE TEMP TABLE documents (
        id uuid PRIMARY KEY, content text, provider_code text, resource_id text,
        media_type text, deleted_at timestamptz) ON COMMIT PRESERVE ROWS"""))
    goal, description, tracking = uuid4(), uuid4(), uuid4()
    await db.execute(text("INSERT INTO goals VALUES(:g,:d,:t,NULL)"),
                     {"g": goal, "d": description, "t": tracking})
    await db.execute(text("""INSERT INTO documents(id,content,media_type)
        VALUES (:d,'<h1>Current objective</h1>','text/html'),
               (:t,'<p>Latest progress &amp; evidence</p>','text/html')"""),
                     {"d": description, "t": tracking})
    await db.commit()
    try:
        yield db, goal, description, tracking
    finally:
        await db.rollback()
        await db.execute(text("DROP TABLE IF EXISTS pg_temp.goals, pg_temp.documents"))
        await db.commit()


def test_content_transfer_only_applies_to_document_reference_retirement():
    assert not needs_content(SchemaTransitionSet())
    assert needs_content(SchemaTransitionSet(removed_columns=frozenset({"goals.description_document_id"})))


@pytest.mark.asyncio
async def test_current_html_transfers_once_and_sources_retire_after_verification(legacy_content):
    db, goal, _, _ = legacy_content
    delta = SchemaTransitionSet()
    assert not await content_complete(db, delta)
    await transfer_content(db, delta)
    assert await content_complete(db, delta)
    await transfer_content(db, delta)
    assert await db.scalar(text("SELECT description FROM goals WHERE id=:id"), {"id": goal}) == "<h1>Current objective</h1>"
    assert await db.scalar(text("SELECT content FROM documents WHERE deleted_at IS NULL")) == "<p>Latest progress &amp; evidence</p>"
    assert await db.scalar(text("SELECT count(*) FROM documents WHERE deleted_at IS NULL")) == 1
    await db.execute(text("ALTER TABLE goals DROP COLUMN description_document_id"))
    assert await content_complete(db, delta)


@pytest.mark.asyncio
async def test_missing_source_rolls_back_both_content_and_retirement(legacy_content):
    db, _, description, _ = legacy_content
    await db.execute(text("DELETE FROM documents WHERE id=:id"), {"id": description})
    await db.commit()
    with pytest.raises(ValueError, match="missing"):
        async with db.begin_nested():
            await transfer_content(db, SchemaTransitionSet())
    assert await db.scalar(text("SELECT description FROM goals")) is None
    assert await db.scalar(text("SELECT count(*) FROM documents WHERE deleted_at IS NOT NULL")) == 0


@pytest.mark.asyncio
async def test_transfer_reads_latest_external_bytes_and_refuses_divergent_target(legacy_content, monkeypatch):
    from app.goal import dbadmin
    from unittest.mock import AsyncMock
    db, _, description, tracking = legacy_content
    await db.execute(text("""UPDATE documents SET content=NULL,provider_code='synthetic',
        resource_id='current-snapshot' WHERE id=:id"""), {"id": description})
    storage = AsyncMock()
    storage.read.return_value = b"<p>External current HTML</p>"
    monkeypatch.setattr(dbadmin, "get_storage", lambda _code: storage)
    await transfer_content(db, SchemaTransitionSet())
    storage.read.assert_awaited_once_with("current-snapshot")
    assert await db.scalar(text("SELECT description FROM goals")) == "<p>External current HTML</p>"
    assert await db.scalar(text("SELECT deleted_at FROM documents WHERE id=:id"), {"id": tracking}) is None
    await db.execute(text("UPDATE goals SET description='<p>Different</p>'"))
    with pytest.raises(ValueError, match="differ"):
        await transfer_content(db, SchemaTransitionSet())


@pytest.mark.asyncio
async def test_a_document_used_for_tracking_is_never_retired_as_a_description(legacy_content):
    db, _, _, tracking = legacy_content
    await db.execute(text("UPDATE goals SET description_document_id=:id"), {"id": tracking})
    with pytest.raises(ValueError, match="also used for tracking"):
        await transfer_content(db, SchemaTransitionSet())
    assert await db.scalar(text("SELECT count(*) FROM documents WHERE deleted_at IS NOT NULL")) == 0
