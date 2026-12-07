"""File Sharing adapter over canonical documents and their attachments."""
from __future__ import annotations
from typing import Literal, cast
from uuid import UUID
from . import document_attachment_service, document_service, resource_service as service
from .content_validation import DocumentFormat
from .schemas import DocumentUpdate,DocumentPayload
from core.util import read_html_page, visible_text
import base64
from hashlib import sha256
from core.database import get_db
from sqlalchemy import select, func, or_
from .models import Document, DocumentRevision
from .access import readable_item_clause
from .creation_keys import work_file_creation_key
from .formats import document_format_definition
from .tool_access import require_document_tool_scope


async def read_file_resource_text(
    item_id: UUID, *, agent_id: int, work_id: UUID | None,
    expected_kind: str, offset: int, max_chars: int, revision: int | None = None,
    selector: str | None = None,
) -> dict[str, object]:
    if selector is not None:
        await require_document_tool_scope(agent_id, item_id)
    item, body, _, content_type, media_type = await service.get_item(item_id, agent_id=agent_id, revision=revision,
        record_llm_access=True, work_id=work_id, include_revisions=False)
    if revision is not None and item.node_kind != "document":
        raise service.DocumentConflictError("The selected resource is not a document.")
    actual_revision = revision if revision is not None else item.revision
    if selector is not None:
        read_selection = document_format_definition(item.document_format).read_selection
        if read_selection is None:
            raise ValueError("This document format does not support selected reads.")
        source, media_type = read_selection(body.decode("utf-8"), selector)
    elif media_type == "text/html":
        return {**read_html_page(body.decode(), offset=offset, max_chars=max_chars),
            "revision": actual_revision, "content_profile": item.content_profile}
    else:
        source = body if content_type == "binary" else body.decode("utf-8")
    start = min(max(0, offset), len(source))
    end = min(len(source), start + max_chars)
    fragment = source[start:end]
    content = base64.b64encode(fragment).decode("ascii") if isinstance(fragment, bytes) else fragment
    return dict(content=content, encoding="base64" if isinstance(fragment, bytes) else "utf-8",
        media_type=media_type, start=start, end=end, total=len(source),
        next_offset=end if end < len(source) else None, revision=actual_revision)


async def search_file_resources(
    *, agent_id: int, work_id: UUID | None, expected_kind: str,
    query: str, mode: Literal["name", "text", "semantic"], limit: int | None,
    offset: int, conversation_turn: object | None = None,
) -> dict[str, object]:
    """Search the canonical Document index with live ACLs and bounded pagination.

    Optional indexes preserve ranked passages. Admission and revision freshness
    are checked again here; discovery remains available without any adapter.
    """
    page_size = limit or 50
    if not 1 <= page_size <= 500 or offset < 0:
        raise ValueError("Invalid document search pagination")
    from .search_index import document_search_index
    index = document_search_index()
    if index is not None and mode != "name" and query.strip():
        indexed = await index(agent_id=agent_id, work_id=work_id, expected_kind="document",
            query=query, mode=mode, limit=page_size, offset=offset, conversation_turn=conversation_turn)
        candidates = cast(list[dict[str, object]], indexed.get("hits", []))
        if candidates:
            identities = [UUID(str(hit["id"])) for hit in candidates]
            rows = (await get_db().execute(select(Document.id, Document.revision).where(
                Document.id.in_(identities), readable_item_clause(agent_id), Document.document_format.not_in(("dataset", "process")),
            ))).all()
            versions = {identity: revision for identity, revision in rows}
            if all(versions.get(identity) == hit["revision"] for identity, hit in zip(identities, candidates, strict=True)):
                return indexed
    filters = [readable_item_clause(agent_id), Document.document_format.not_in(("dataset", "process"))]
    if query.strip():
        pattern = "%" + query.strip().replace("%", "\\%").replace("_", "\\_") + "%"
        filters.append(Document.title.ilike(pattern, escape="\\") if mode == "name" else or_(
            Document.search_vector.op("@@")(func.websearch_to_tsquery("simple", query)),
            Document.title.ilike(pattern, escape="\\"),
            Document.search_text.ilike(pattern, escape="\\"),
        ))
    db = get_db()
    total = int(await db.scalar(select(func.count()).select_from(Document).where(*filters)) or 0)
    rows = list(await db.scalars(select(Document).where(*filters).order_by(
        func.lower(Document.title), Document.id).offset(offset).limit(page_size)))
    hits: list[dict[str, object]] = []
    for item in rows:
        access = await service.assert_item_access(item, agent_id)
        hits.append(dict(id=str(item.id), uri=f"{'data' if item.document_format == 'data' else 'document'}://{item.id}", node_kind="document",
            title=item.title, filename=item.filename, media_type=item.media_type,
            size=item.size_bytes, revision=item.revision, checksum=item.content_hash,
            updated_at=item.updated_at.isoformat() if item.updated_at is not None else None, score=1.0,
            excerpt="" if mode == "name" else visible_text(item.search_text)[:500], can_write=access.can_write,
            metadata={"document_format": item.document_format,
                "format_version": item.format_version, "temporal": item.temporal},
            source_refs=await service.source_refs(item.id), retrieval_sources=["document_lexical"], passages=[]))
    more = offset + len(hits) < total
    return dict(hits=hits, total=total, has_more=more, next_offset=offset+len(hits) if more else None,
        retrieval_mode="lexical", degraded=mode=="semantic",
        degradation_reason="Document semantic search is unavailable" if mode=="semantic" else None)

async def create_document_file_resource(
    *,
    agent_id: int,
    work_id: UUID | None,
    title: str,
    content: str,
    document_format: DocumentFormat = "text",
    binary_content: bytes | None = None,
    operation_id: UUID | None = None,
    runtime: str = "internal",
) -> dict[str, object]:
    """Create a private working document from an explicit text-file copy."""

    work_link = None
    if work_id is not None and operation_id is not None:
        from app.work.facade import WorkFileLink

        work_link = WorkFileLink(work_id, operation_id, agent_id, runtime)
    creation_key = work_file_creation_key(work_link.agent_id, work_link.work_id, work_link.operation_id) if work_link else None
    item = await document_service.create_document(
        owner_agent_id=agent_id,
        title=title,
        content=content,
        document_format=document_format,
        work_id=work_id,
        binary_content=binary_content,
        agent_authored=True,
        creation_key=creation_key,
        work_file_link=work_link,
    )
    return {"id": str(item.id), "size": item.size_bytes if creation_key is None or item.revision == 1 else None,
            "revision": 1 if creation_key is not None else item.revision}


async def recover_document_file_creation(agent_id: int, work_id: UUID, operation_id: UUID) -> dict[str, object] | None:
    """Read the initial receipt for this work item operation through the current document ACL."""
    row = (await get_db().execute(select(Document.id, Document.document_format, DocumentRevision.title).join(
        DocumentRevision, DocumentRevision.document_id == Document.id,
    ).where(
        Document.creation_key == work_file_creation_key(agent_id, work_id, operation_id),
        Document.provider_code == "native", DocumentRevision.revision == 1,
        Document.deleted_at.is_(None), readable_item_clause(agent_id),
    ))).one_or_none()
    if row is None:
        return None
    identity, document_format, name = row
    scheme = "data" if document_format == "data" else "document"
    return {"uri": f"{scheme}://{identity}", "operation": "create", "state": "created", "revision": 1, "name": name}

async def list_document_attachment_file_resources(
    document_id: UUID,
    *,
    agent_id: int,
) -> dict[str, object]:
    """List attachment metadata under one authorized document."""

    item, _content, access, _content_type, _media_type = await service.get_item(
        document_id,
        agent_id=agent_id,
    )
    if item.node_kind != "document":
        raise service.DocumentConflictError("The selected memory is not a document.")
    attachments = await document_attachment_service.attachment_companions(document_attachment_service.attachments_from_item(item))
    return {
        "attachments": [value.model_dump(mode="json") for value in attachments],
        "can_write": access.can_write,
    }

async def describe_document_attachment_file_resource(
    document_id: UUID,
    attachment_id: UUID,
    *,
    agent_id: int,
) -> dict[str, object]:
    """Describe one attachment after applying its parent document ACL."""

    item, _, access, _, _ = await service.get_item(document_id, agent_id=agent_id)
    attachment = next((entry for entry in document_attachment_service.attachments_from_item(item, include_retained=True) if entry.id == attachment_id), None)
    if attachment is None:
        raise service.DocumentNotFoundError("Document attachment not found.")
    attachment = (await document_attachment_service.attachment_companions([attachment]))[0]
    return {**attachment.model_dump(mode="json"), "can_write": access.can_write}

async def create_document_attachment_file_resource(
    document_id: UUID,
    *,
    agent_id: int,
    name: str,
    content: bytes,
) -> dict[str, object]:
    """Create one immutable attachment under an editable document."""

    attachment = await document_attachment_service.add_document_attachment_bytes(
        document_id,
        actor_agent_id=agent_id,
        name=name,
        media_type=None,
        content=content,
    )
    return attachment.model_dump(mode="json")

async def read_document_attachment_file_resource(
    document_id: UUID,
    attachment_id: UUID,
    *,
    agent_id: int,
) -> tuple[dict[str, object], bytes]:
    """Read one attachment after applying its parent document ACL."""

    attachment, content = await document_attachment_service.read_document_attachment(
        document_id,
        attachment_id,
        actor_agent_id=agent_id,
    )
    return attachment.model_dump(mode="json"), content

async def delete_document_attachment_file_resource(
    document_id: UUID,
    attachment_id: UUID,
    *,
    agent_id: int,
) -> None:
    """Delete one attachment from an editable document."""

    await document_attachment_service.delete_document_attachment(
        document_id,
        attachment_id,
        actor_agent_id=agent_id,
    )

async def describe_file_resource(
    item_id: UUID,
    *,
    agent_id: int,
    expected_kind: Literal["document"],
    revision: int | None = None,
) -> dict[str, object]:
    """Describe an authorized item without leaking its storage locator."""

    item, _content, access, _content_type, media_type = await service.get_item(
        item_id,
        agent_id=agent_id,
        revision=revision,
        include_revisions=False,
    )
    if expected_kind == "document" and item.node_kind != "document":
        raise service.DocumentConflictError("The selected memory is not a document.")
    if revision is not None:
        return {"title": item.title, "filename": item.filename, "media_type": media_type,
            "revision": revision, "checksum": sha256(_content).hexdigest(), "size": len(_content)}
    return {
        "id": str(item.id),
        "title": item.title,
        "filename": item.filename,
        "media_type": media_type,
        "size": item.size_bytes,
        "revision": item.revision,
        "lock_version": item.lock_version,
        "checksum": item.content_hash,
        "can_write": access.can_write and item.node_kind == "document",
        "can_rename": service.can_rename_document(item, access),
        "updated_at": item.updated_at.isoformat() if item.updated_at else None,
        "metadata": {
            "temporal": item.temporal,
            "document_format": item.document_format,
            "format_version": item.format_version,
            "folder": str(item.metadata_.get("document_path") or ""),
            "content_profile": item.content_profile,
            "content_profile_version": item.content_profile_version,
            "offset_unit": "byte" if item.content_type == "binary" else "block" if media_type == "text/html" else "character",
            "node_kind": item.node_kind,
        },
    }

async def write_document_resource_text(
    item_id: UUID,
    *,
    agent_id: int,
    work_id: UUID | None,
    content: str | bytes,
    expected_revision: int | None,
    selector: str | None = None,
    edit_selection: bool = False,
) -> dict[str, object]:
    """Replace an authorized document with optimistic concurrency."""

    if expected_revision is None:
        raise service.DocumentConflictError(
            "expected_revision is required to replace a document; call file_read first."
        )
    if selector is not None:
        await require_document_tool_scope(agent_id, item_id)
    item, original, access, _, _ = await service.get_item(
        item_id,
        agent_id=agent_id,
    )
    if item.node_kind != "document":
        raise service.DocumentConflictError("The selected memory is not a document.")
    if selector is not None:
        if not access.can_write:
            raise service.DocumentPermissionError("Document write access required")
        if item.revision != expected_revision:
            raise service.DocumentConflictError("Document revision conflict; call file_read again.")
        definition = document_format_definition(item.document_format)
        mutate = definition.edit_selection if edit_selection else definition.write_selection
        if mutate is None:
            raise ValueError("This document format does not support the requested selection operation.")
        content = mutate(original.decode("utf-8"), selector, content.decode("utf-8") if isinstance(content, bytes) else content)
    updated = await service.update_item(
        item_id,
        DocumentUpdate(
            expected_revision=expected_revision,
            payload=DocumentPayload(base64=base64.b64encode(content).decode("ascii")) if isinstance(content, bytes)
                else DocumentPayload(text=content),
        ),
        actor_agent_id=agent_id,
        actor_work_id=work_id,
        document_revision_author_agent_id=agent_id,
        enforce_tool_scope=selector is not None,
    )
    return {
        "state": "written",
        "size": updated.size_bytes,
        "revision": updated.revision,
    }

async def append_document_resource_text(
    item_id: UUID,
    *,
    agent_id: int,
    work_id: UUID | None,
    content: str,
    expected_revision: int | None = None,
) -> dict[str, object]:
    """Append text through the existing document concurrency contract."""

    return await document_service.append_document(
        item_id,
        actor_agent_id=agent_id,
        work_id=work_id,
        content=content,
        expected_revision=expected_revision,
    )
