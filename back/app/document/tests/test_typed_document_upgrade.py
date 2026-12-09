"""Real schema expansion/resume and immutable binary revision lifetimes."""

from uuid import uuid4

import pytest
from sqlalchemy import select

from app.document import document_service, resource_service
from app.document.content import bind_binary_content
from app.document.models import DocumentRevision
from core.storage import FileAlias, file_path, get_storage, register_file, retire_file_reference, purge_retired_file


@pytest.mark.asyncio
async def test_binary_historical_reference_preserves_exact_bytes(db, agents, memory_storage):
    owner, _ = agents
    document = await document_service.create_document(owner_agent_id=owner.id,
        title="Synthetic storage lifetime", content="<p>Initial</p>", work_id=None)
    identity = uuid4()
    path = file_path(identity)
    path.parent.mkdir(parents=True, exist_ok=True)
    source = b"synthetic-binary\x00\xff\x01"
    path.write_bytes(source)
    file = await register_file(identity, name="synthetic.bin", media_type="application/octet-stream", alias="file://synthetic-source")
    document.revision = 2
    await bind_binary_content(document, identity)
    db.add(DocumentRevision(document_id=document.id, revision=2, file_id=identity, storage_kind="file",
        provider_code="native", resource_id=str(identity), content=None, content_type="binary",
        media_type=file.media_type, content_hash=file.sha256, title=document.title))
    await db.commit()
    assert await get_storage("native").read(str(identity)) == source
    document.file_id, document.storage_kind = None, "text"
    document.content, document.resource_id = "<p>Later</p>", str(uuid4())
    await db.commit()
    await retire_file_reference("file://synthetic-source")
    await db.commit()
    assert not await purge_retired_file(identity)
    assert await get_storage("native").read(str(identity)) == source
    assert path.read_bytes() == source
    await resource_service.delete_document(document.id, actor_agent_id=owner.id)
    assert document.file_id is None and document.storage_kind == "text"
    assert await db.scalar(select(FileAlias.id).where(FileAlias.file_id == identity)) is None
