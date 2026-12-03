"""Check native repair against a prefix already committed by the Python transfer."""

import json
from datetime import datetime, timezone
from hashlib import sha256
from uuid import UUID, uuid4

import pytest
from sqlalchemy import select, text

from app.dataset.migration import migrate_legacy
from app.dataset.models import DatasetAlias, DatasetAttachment, DatasetWriteBudget
from app.document import Document, DocumentAppWriteBudget, DocumentRevision
from core.database import get_db_session, run_postgres_command
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel


async def _transfer(*, triggered):
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    result = await run_postgres_command(binary, "dbadmin-run-native-action", {
        "key": "app.dataset.legacy_documents", "phase": "after_expand",
        "delta": {"added_tables": ["datasets"]} if triggered else {},
    }, timeout=30)
    return json.loads(result)


def _legacy(identity, owner, body, *, metadata=None, revision=1):
    return Document(id=identity, owner_user_id=owner, title="Synthetic historical JSON",
        document_format="dataset", provider_code="native", resource_id=str(uuid4()), content=body,
        content_type="text", media_type="application/json", content_hash=sha256(body.encode()).hexdigest(),
        size_bytes=len(body.encode()), keywords=[], metadata_=metadata or {}, revision=revision)


async def _versions(session, identities):
    return (await session.execute(text("""
        SELECT 'document', d.id::text, d.xmin::text FROM documents d WHERE d.id=ANY(:ids)
        UNION ALL
        SELECT 'revision', r.id::text, r.xmin::text FROM document_revisions r WHERE r.document_id=ANY(:ids)
        UNION ALL
        SELECT 'alias', a.id::text, a.xmin::text FROM dataset_aliases a WHERE a.dataset_id=ANY(:ids)
        UNION ALL
        SELECT 'attachment', a.id::text, a.xmin::text FROM dataset_attachments a WHERE a.dataset_id=ANY(:ids)
        UNION ALL
        SELECT 'budget', b.id::text, b.xmin::text FROM dataset_write_budgets b WHERE b.dataset_id=ANY(:ids)
        ORDER BY 1,2
    """), {"ids": identities})).all()


@pytest.mark.asyncio
async def test_native_legacy_transfer_accepts_only_equivalent_duplicates_and_keeps_committed_prefix(
    committed_database, memory_storage,
):
    prefix, first, last = (UUID(int=index) for index in (1, 2, 3))
    now = datetime(2026, 1, 2, tzinfo=timezone.utc)
    attachment_id = uuid4()
    attachment = {"id": str(attachment_id), "name": "Synthetic proof", "media_type": "text/plain",
                  "size_bytes": 4, "created_at": now.isoformat()}
    async with get_db_session() as session:
        owner = UserModel(email="synthetic-native-data-prefix@example.test", hashed_password="unused", is_active=True)
        session.add(owner)
        await session.flush()
        owner_id = owner.id
        original = _legacy(prefix, owner_id, '{"migrated_by_python":true}')
        session.add(original)
        await session.flush()
        await migrate_legacy()
        prefix_before = await _versions(session, [prefix])
        assert await session.scalar(select(DatasetAlias.id).where(DatasetAlias.dataset_id == prefix)) is not None

    earlier = '{\n "previous":false\n}'
    current = '{\n "current":true\n}'
    async with committed_database.begin() as session:
        first_document = _legacy(first, owner_id, current, revision=2)
        last_document = _legacy(last, owner_id, '[]', metadata={
            "document_attachments": [attachment], "retained_document_attachments": [attachment],
        })
        session.add_all((first_document, last_document))
        await session.flush()
        first_revision = DocumentRevision(document_id=first, revision=1, provider_code="native",
            resource_id=str(uuid4()), content=earlier, content_type="text", media_type="application/json",
            content_hash=sha256(earlier.encode()).hexdigest(), title=first_document.title, metadata_={},
            document_content_version=False)
        session.add(first_revision)
        session.add(DatasetAttachment(id=attachment_id, dataset_id=last,
            uri=f"document://{last}/attachments/{attachment_id}", name=attachment["name"],
            media_type="text/plain", size_bytes=4, created_at=now))
        budget = DatasetWriteBudget(dataset_id=last, user_id=owner_id, window_start=now, writes=2, bytes_written=8)
        session.add_all((budget, DocumentAppWriteBudget(dataset_id=last, user_id=owner_id,
            window_start=now, writes=3, bytes_written=8)))
        await session.flush()
        budget_id, revision_id = budget.id, first_revision.id
        before = await _versions(session, [prefix, first, last])

    failed = await _transfer(triggered=True)
    assert failed["status"] == "failed" and "conflicting" in failed["message"].lower()
    async with committed_database.begin() as session:
        assert await _versions(session, [prefix, first, last]) == before
        assert await _versions(session, [prefix]) == prefix_before
        assert (await session.get(Document, first)).document_format == "dataset"
        assert (await session.get(Document, last)).document_format == "dataset"
        (await session.get(DatasetWriteBudget, budget_id)).writes = 3

    assert (await _transfer(triggered=False))["status"] == "applied"
    async with committed_database() as session:
        assert await _versions(session, [prefix]) == prefix_before
        assert (await session.get(DatasetAttachment, attachment_id)).dataset_id == last
        assert (await session.get(DatasetWriteBudget, budget_id)).writes == 3
        historic = await session.get(DocumentRevision, revision_id)
        assert historic.document_content_version and historic.content == earlier
        source = await session.scalar(select(DatasetAlias).where(DatasetAlias.dataset_id == first))
        assert source is not None and source.source_revision == 2
        assert source.source_hash == sha256(current.encode()).hexdigest()
        assert source.manifest == {"revisions": {"1": sha256(earlier.encode()).hexdigest()}}
        versions = await _versions(session, [prefix, first, last])

    assert (await _transfer(triggered=True))["status"] == "already_satisfied"
    async with committed_database() as session:
        assert await _versions(session, [prefix, first, last]) == versions
