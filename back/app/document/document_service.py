"""Collaborative operations for HTML and JSON Dataset documents."""

from __future__ import annotations
from .models import Document
from .document_cloning import DocumentCloneSource, PreparedDocumentClone

import re
import base64
from typing import TYPE_CHECKING, Literal
from uuid import UUID

from sqlalchemy.orm.exc import StaleDataError
from sqlalchemy import select

from app.agent import Agent
from core.database import get_db
from core.util import normalize_html, read_html_page, replace_visible_text, html_blocks, visible_text

from . import resource_service as service
from .models import DocumentRevision
from .content_validation import DocumentFormat, document_media_type
from .schemas import (
    DocumentGrantUpdate,
    DocumentItemCreate,
    DocumentUpdate,
    DocumentPayload,
    DocumentSourceCreate,
)

if TYPE_CHECKING:
    from app.work.facade import WorkFileLink


DocumentAccess = Literal["read", "edit", "none"]

_READ_MAX_CHARS = 2_000_000
_EDIT_MATCH_MAX_CHARS = 100_000
_EDIT_CONTENT_MAX_CHARS = 500_000
_QUERY_MAX_CHARS = 500
_TOKEN_RE = re.compile(r"\w+", flags=re.UNICODE)


def format_payload(code: str, content: str, binary_content: bytes | None = None) -> DocumentPayload:
    from .formats import document_format_definition
    definition = document_format_definition(code)
    if definition.storage_kind == "file":
        source = binary_content if binary_content is not None else definition.initial_binary
        if source is None:
            raise ValueError("Binary format content is required")
        return DocumentPayload(base64=base64.b64encode(source).decode("ascii"))
    return DocumentPayload(text=content)


def _assert_document(item: Document) -> None:
    if item.node_kind != "document":
        raise service.DocumentConflictError("The selected memory is not a document.")


def _decode_document(content: bytes) -> str:
    try:
        return content.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise service.DocumentConflictError(
            "A working document must contain UTF-8 text."
        ) from exc


def _normalize_document_path(path: str) -> str:
    """Normalize one logical document folder without accepting traversal segments."""

    parts: list[str] = []
    for raw_part in path.strip().replace("\\", "/").split("/"):
        part = raw_part.strip()
        if not part:
            continue
        if part in {".", ".."}:
            raise ValueError("A document folder cannot contain '.' or '..'.")
        parts.append(part)
    normalized = "/".join(parts)
    if len(normalized) > 500:
        raise ValueError("A document folder cannot exceed 500 characters.")
    return normalized


def _query_start(content: str, query: str) -> int:
    """Locate one useful deterministic passage without another model call."""

    normalized = query.strip()[:_QUERY_MAX_CHARS]
    if not normalized:
        return 0
    folded_content = content.casefold()
    exact = folded_content.find(normalized.casefold())
    if exact >= 0:
        return content.rfind("\n", 0, exact) + 1

    terms = {
        token.casefold()
        for token in _TOKEN_RE.findall(normalized)
        if len(token) >= 2
    }
    if not terms:
        return 0
    best_start = 0
    best_score = 0
    start = 0
    for match in re.finditer(r"\n\s*\n", content):
        end = match.start()
        paragraph_terms = {
            token.casefold() for token in _TOKEN_RE.findall(content[start:end])
        }
        score = len(terms & paragraph_terms)
        if score > best_score:
            best_start = start
            best_score = score
        start = match.end()
    paragraph_terms = {
        token.casefold() for token in _TOKEN_RE.findall(content[start:])
    }
    if len(terms & paragraph_terms) > best_score:
        best_start = start
    return best_start


def _mutation_payload(item: Document, *, state: str) -> dict[str, object]:
    return {
        "document_id": str(item.id),
        "title": item.title,
        "revision": item.revision,
        "state": state,
        "size_bytes": item.size_bytes,
    }


async def _is_immediate_append_retry(
    item: Document,
    *,
    actor_agent_id: int,
    work_id: UUID | None,
    current: str,
    content: str,
) -> bool:
    """Recognize the exact last append without mistaking a pre-existing suffix."""

    if work_id is None or item.revision < 2:
        return False
    from .models import DocumentAutomationJob
    from .revision_batching import job_key
    pending = await get_db().scalar(select(DocumentAutomationJob.payload).where(
        DocumentAutomationJob.idempotency_key == job_key(item.id)))
    if pending is not None and pending.get("revision") == item.revision:
        return bool(pending.get("document_append") and pending.get("author_agent_id") == actor_agent_id
            and pending.get("work_id") == str(work_id) and current.endswith(content))
    latest = (await get_db().execute(select(
        DocumentRevision.document_append, DocumentRevision.author_agent_id, DocumentRevision.work_id,
    ).where(DocumentRevision.document_id == item.id, DocumentRevision.revision == item.revision))).tuples().one_or_none()
    if (
        latest is None
        or not latest[0]
        or latest[1] != actor_agent_id
        or latest[2] != work_id
    ):
        return False
    # The latest content row identifies the exact append and work. Metadata,
    # sharing and attachment writes never create competing document revisions.
    return current.endswith(content)


async def create_document(
    *,
    owner_agent_id: int,
    title: str,
    content: str,
    work_id: UUID | None,
    folder: str = "",
    keywords: list[str] | None = None,
    metadata: dict[str, object] | None = None,
    deletion_protected: bool = False,
    document_format: DocumentFormat = "text",
    workflow_metadata: bool = False,
    clone_source: DocumentCloneSource | None = None,
    prepared_clone: PreparedDocumentClone | None = None,
    binary_content: bytes | None = None,
    defer_commit: bool = False,
    agent_authored: bool = False,
    creation_key: str | None = None,
    work_file_link: WorkFileLink | None = None,
) -> Document:
    """Create a private, mutable, non-deduplicated working document."""
    if document_format in {"data", "dataset"}:
        if defer_commit:
            raise ValueError("Data document creation commits independently.")
        from .data.service import create
        values = dict(metadata or {})
        normalized_folder = _normalize_document_path(folder)
        if normalized_folder:
            values["document_path"] = normalized_folder
        workflow_key = values.pop("creation_command", None) if workflow_metadata else None
        created = await create(owner_agent_id, title=title, content=content or "[]", metadata=values,
            creation_key=creation_key or (str(workflow_key) if workflow_key else None), keywords=keywords,
            work_file_link=work_file_link)
        if document_format == "dataset":
            from .data.models import DatasetAlias
            if creation_key is None or await get_db().scalar(select(DatasetAlias.id).where(
                    DatasetAlias.legacy_document_id == created.id)) is None:
                get_db().add(DatasetAlias(legacy_document_id=created.id, dataset_id=created.id,
                    source_revision=created.revision, source_hash=created.content_hash, manifest={}))
        await get_db().commit()
        loaded = await service.item_record(created.id)
        assert loaded is not None
        return loaded
    from .formats import document_format_definition
    document_format_definition(document_format)

    normalized_title = title.strip()
    if not normalized_title:
        raise ValueError("A document title is required.")
    normalized_folder = _normalize_document_path(folder)
    source = (
        DocumentSourceCreate(
            source_kind="work",
            source_ref=f"work:{work_id}",
            excerpt=content[:1_000],
            metadata={"node_kind": "document"},
        )
        if work_id is not None
        else None
    )
    item, _created = await service.create_item(
        DocumentItemCreate(
            owner_agent_id=owner_agent_id,
            title=normalized_title,
            payload=format_payload(document_format, content, binary_content),
            node_kind="document",
            document_format=document_format,
            media_type=document_media_type(document_format),
            keywords=keywords or [],
            metadata={
                **(metadata or {}),
                **(
                    {"document_path": normalized_folder}
                    if normalized_folder
                    else {}
                ),
            },
            visibility="private",
            source=source,
        ),
        actor_work_id=work_id,
        deletion_protected=deletion_protected,
        deduplicate=False,
        workflow_metadata=workflow_metadata,
        clone_source=clone_source,
        prepared_clone=prepared_clone,
        defer_commit=defer_commit,
        agent_authored=agent_authored,
        creation_key=creation_key,
        work_file_link=work_file_link,
    )
    return item


async def create_user_document(
    *,
    owner_user_id: int,
    editor_agent_id: int | None,
    title: str,
    content: str,
    folder: str = "",
    document_format: DocumentFormat = "text",
    clone_source: DocumentCloneSource | None = None,
    prepared_clone: PreparedDocumentClone | None = None,
    binary_content: bytes | None = None,
) -> Document:
    """Create a private User-owned document without an implicit Agent grant."""
    if document_format == "data":
        from core.user import HumanActor
        from .data.service import create
        normalized_folder = _normalize_document_path(folder)
        created = await create(HumanActor(owner_user_id), title=title, content=content or "[]",
            metadata={"document_path": normalized_folder} if normalized_folder else None)
        await get_db().commit()
        loaded = await service.item_record(created.id)
        assert loaded is not None
        return loaded

    normalized_title = title.strip()
    if not normalized_title:
        raise ValueError("A document title is required.")
    normalized_folder = _normalize_document_path(folder)
    item, _created = await service.create_item(
        DocumentItemCreate(
            owner_agent_id=editor_agent_id,
            title=normalized_title,
            payload=format_payload(document_format, content, binary_content),
            node_kind="document",
            document_format=document_format,
            media_type=document_media_type(document_format),
            keywords=[],
            metadata=(
                {"document_path": normalized_folder}
                if normalized_folder
                else {}
            ),
            visibility="private",
        ),
        deduplicate=False,
        owner_user_id=owner_user_id,
        clone_source=clone_source,
        prepared_clone=prepared_clone,
    )
    return item


async def read_document(
    document_id: UUID,
    *,
    actor_agent_id: int,
    work_id: UUID | None,
    query: str = "",
    offset: int = 0,
    max_chars: int = 20_000,
) -> dict[str, object]:
    """Return one bounded passage and a continuation offset."""

    item, raw_content, access, _content_type, _media_type = await service.get_item(
        document_id,
        agent_id=actor_agent_id,
        record_llm_access=True,
        work_id=work_id,
        include_revisions=False,
    )
    _assert_document(item)
    content = _decode_document(raw_content)
    if _media_type == "text/html":
        blocks = html_blocks(content)
        start_block = max(0, offset)
        if query.strip():
            start_block = next((index for index, block in enumerate(blocks) if query.casefold() in visible_text(block).casefold()), 0)
        return {
            "document_id": str(item.id), "title": item.title, "revision": item.revision,
            "document_format": item.document_format,
            "can_write": access.can_write, "content_profile": item.content_profile,
            **read_html_page(content, offset=start_block, max_chars=max(1, min(max_chars, _READ_MAX_CHARS))),
        }
    limit = max(1, min(max_chars, _READ_MAX_CHARS))
    start = _query_start(content, query) if query.strip() else max(0, offset)
    start = min(start, len(content))
    end = min(len(content), start + limit)
    return {
        "document_id": str(item.id),
        "title": item.title,
        "revision": item.revision,
        "content": content[start:end],
        "document_format": item.document_format,
        "media_type": _media_type,
        "offset_unit": "character",
        "start": start,
        "end": end,
        "total": len(content),
        "next_offset": end if end < len(content) else None,
        "can_write": access.can_write,
    }


async def edit_document(
    document_id: UUID,
    *,
    actor_agent_id: int,
    work_id: UUID | None,
    old_text: str,
    new_text: str,
) -> dict[str, object]:
    """Replace one exact unique passage with optimistic concurrency."""

    if not old_text:
        raise ValueError("old_text must not be empty.")
    if len(old_text) > _EDIT_MATCH_MAX_CHARS:
        raise ValueError(
            f"old_text exceeds {_EDIT_MATCH_MAX_CHARS} characters."
        )
    if len(new_text) > _EDIT_CONTENT_MAX_CHARS:
        raise ValueError(
            f"new_text exceeds {_EDIT_CONTENT_MAX_CHARS} characters."
        )
    item, raw_content, access, _content_type, _media_type = await service.get_item(
        document_id,
        agent_id=actor_agent_id,
        include_revisions=False,
    )
    _assert_document(item)
    if not access.can_write:
        raise service.DocumentPermissionError("Document edit access denied.")
    content = _decode_document(raw_content)
    occurrences = (visible_text(content) if _media_type == "text/html" else content).count(old_text)
    if occurrences == 0:
        raise service.DocumentConflictError(
            "old_text was not found. Read the current document and retry with an exact passage."
        )
    if occurrences > 1:
        raise service.DocumentConflictError(
            "old_text is ambiguous. Read a larger unique passage and retry."
        )
    updated_content = (replace_visible_text(content, old_text, new_text) if _media_type == "text/html" else content.replace(old_text, new_text, 1))
    try:
        updated = await service.update_item(
            document_id,
            DocumentUpdate(
                expected_revision=item.revision,
                payload=DocumentPayload(text=updated_content),
            ),
            actor_agent_id=actor_agent_id,
            actor_work_id=work_id,
            document_revision_author_agent_id=actor_agent_id,
            include_revisions=False,
        )
    except StaleDataError as exc:
        raise service.DocumentConflictError(
            "The document changed concurrently. Read it again and retry."
        ) from exc
    return _mutation_payload(updated, state="edited")


async def append_document(
    document_id: UUID,
    *,
    actor_agent_id: int,
    work_id: UUID | None,
    content: str,
    expected_revision: int | None = None,
) -> dict[str, object]:
    """Append one bounded passage, suppressing an immediate retry."""

    if not content:
        raise ValueError("Append content must not be empty.")
    if len(content) > _EDIT_CONTENT_MAX_CHARS:
        raise ValueError(
            f"Append content exceeds {_EDIT_CONTENT_MAX_CHARS} characters."
        )
    item, raw_content, access, _content_type, _media_type = await service.get_item(
        document_id,
        agent_id=actor_agent_id,
        include_revisions=False,
    )
    _assert_document(item)
    if not access.can_write:
        raise service.DocumentPermissionError("Document edit access denied.")
    current = _decode_document(raw_content)
    if _media_type == "text/html":
        content = normalize_html(content, profile=item.content_profile)
    if await _is_immediate_append_retry(
        item,
        actor_agent_id=actor_agent_id,
        work_id=work_id,
        current=current,
        content=content,
    ):
        return _mutation_payload(item, state="unchanged")
    if expected_revision is not None and expected_revision != item.revision:
        raise service.DocumentConflictError("The document changed; read it and retry with its revision.")
    try:
        updated = await service.update_item(
            document_id,
            DocumentUpdate(
                expected_revision=item.revision,
                payload=DocumentPayload(text=current + content),
            ),
            actor_agent_id=actor_agent_id,
            actor_work_id=work_id,
            document_revision_author_agent_id=actor_agent_id,
            document_append=True,
            include_revisions=False,
        )
    except StaleDataError as exc:
        raise service.DocumentConflictError(
            "The document changed concurrently. Read it again and retry."
        ) from exc
    return _mutation_payload(updated, state="appended")


async def share_document(
    document_id: UUID,
    *,
    owner_agent_id: int,
    target_agent_id: int,
    access: DocumentAccess,
    work_id: UUID | None,
) -> dict[str, object]:
    """Set or remove one collaborator grant; only the owner may call it."""

    item, _effective = await service.get_item_metadata(
        document_id,
        agent_id=owner_agent_id,
    )
    _assert_document(item)
    if item.owner_agent_id != owner_agent_id:
        raise service.DocumentPermissionError(
            "Only the document owner can change collaborators."
        )
    if target_agent_id == owner_agent_id:
        raise service.DocumentConflictError(
            "The document owner already has edit access."
        )
    if await get_db().get(Agent, target_agent_id) is None:
        raise service.DocumentNotFoundError("Target agent not found.")
    if access == "none":
        updated = await service.remove_item_grant(
            document_id,
            target_agent_id,
            actor_agent_id=owner_agent_id,
            actor_work_id=work_id,
            include_revisions=False,
        )
    else:
        updated = await service.set_item_grant(
            document_id,
            target_agent_id,
            DocumentGrantUpdate(can_write=access == "edit"),
            actor_agent_id=owner_agent_id,
            actor_work_id=work_id,
            include_revisions=False,
        )
    return {
        "document_id": str(updated.id),
        "revision": updated.revision,
        "shared_with": [
            {
                "agent_id": grant.agent_id,
                "access": "edit" if grant.can_write else "read",
            }
            for grant in sorted(updated.grants, key=lambda value: value.agent_id or 0) if grant.agent_id is not None
        ],
    }


__all__ = [
    "DocumentAccess",
    "append_document",
    "create_document",
    "create_user_document",
    "edit_document",
    "read_document",
    "share_document",
]
