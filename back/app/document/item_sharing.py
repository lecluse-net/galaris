"""Atomic sharing of memory items and documents, independent of Agent identity."""

from app.share import sharing_directory as principal_directory, sharing_state, replace_sharing, set_grant

from uuid import UUID
from typing import Literal

from sqlalchemy import select
from sqlalchemy.orm import load_only, raiseload

from app.agent import AgentManagementScope
from app.services.contracts import current_tool_execution
from core.authorize import Privileges, check_privilege
from core.database import get_db
from core.user import HumanActor, get_user_record

from . import resource_service as service
from .access import human_item_access, managed_item_agent_ids
from .models import Document
from .schemas import DocumentSharing, DocumentSharingUpdate, DocumentSharingLevelUpdate
from . import sharing_inheritance
from .tool_access import require_document_tool_scope


async def item_actor(
    document_id: UUID, scope: AgentManagementScope, *, write: bool = False,
    document_only: bool = False,
) -> int | HumanActor:
    # Actor selection evaluates the live SQL policies below; it needs neither
    # content nor collections that the actual read will load afterward.
    item = await get_db().scalar(select(Document).options(
        load_only(Document.id, Document.node_kind), raiseload("*"),
    ).where(Document.id == document_id))
    if document_only and (item is None or item.node_kind != "document"):
        raise service.DocumentNotFoundError("Document not found")
    if item is None:
        raise service.DocumentNotFoundError("Memory not found")
    human = await human_item_access(item, scope.user_id)
    if human.can_write if write else human.can_read:
        return HumanActor(scope.user_id)
    readable, writable = await managed_item_agent_ids(item, scope.agent_ids)
    candidates = writable if write else readable
    if not candidates:
        raise service.DocumentNotFoundError("Document not found")
    return candidates[0]


async def can_manage(item: Document, scope: AgentManagementScope) -> bool:
    if item.node_kind != "document" or item.source_managed or item.read_only:
        return False
    if item.document_format == "process":
        from .document_policy import orphan_process_clause
        orphan = await get_db().scalar(select(Document.id).where(Document.id == item.id, orphan_process_clause()))
        if orphan:
            return await check_privilege(await get_user_record(scope.user_id), "PROCESS_ADMIN", get_db())
    return (
        item.owner_user_id == scope.user_id or scope.allows(item.owner_agent_id)
        or await check_privilege(await get_user_record(scope.user_id), Privileges.DOCUMENT_ADMIN, get_db())
    )


async def sharing(document_id: UUID, scope: AgentManagementScope) -> DocumentSharing:
    await item_actor(document_id, scope)
    item = await service.item_record(document_id, revisions=False, contents=False)
    assert item is not None
    if item.node_kind != "document" and not item.source_managed and item.node_kind not in {"folder", "attachment"}:
        raise service.DocumentNotFoundError("Document not found")
    manage = await can_manage(item, scope)
    return await _sharing_state(item, manage=manage)


async def _sharing_state(item: Document, *, manage: bool) -> DocumentSharing:
    result = await sharing_state(item.share_id, owner_agent_id=item.owner_agent_id,
        owner_user_id=item.owner_user_id, can_manage=manage, lock_version=item.lock_version)
    if item.source_managed and item.visibility == "public":
        result = result.model_copy(update={"level": "public", "can_write": False})
    return result


async def sharing_preview(scope: AgentManagementScope, *, owner_agent_id: int | None) -> DocumentSharing:
    if owner_agent_id is not None:
        scope.require(owner_agent_id)
    return await principal_directory(owner_agent_id=owner_agent_id, owner_user_id=scope.user_id if owner_agent_id is None else None)


async def sharing_directory(*, owner_agent_id: int | None, owner_user_id: int | None) -> DocumentSharing:
    return await principal_directory(owner_agent_id=owner_agent_id, owner_user_id=owner_user_id)


async def update_level(document_id: UUID, data: DocumentSharingLevelUpdate, scope: AgentManagementScope) -> DocumentSharing:
    item = await _editable_sharing(document_id, data.expected_lock_version, scope)
    current = await sharing(document_id, scope)
    data = DocumentSharingLevelUpdate.model_validate((await sharing_inheritance.replacement_intent(item, data, current)).model_dump())
    await sharing_inheritance.prepare_own_sharing(item)
    try:
        await replace_sharing(item.share_id, data, current)
    except LookupError as error:
        raise service.DocumentNotFoundError(str(error)) from error
    item.visibility = "shared" if data.level == "public" or data.grants else "private"
    item.lock_version += 1
    await sharing_inheritance.finish_own_sharing(item)
    await service.commit_item_sharing(item)
    return await sharing(document_id, scope)


async def _editable_sharing(document_id: UUID, expected: int, scope: AgentManagementScope) -> Document:
    await sharing_inheritance.lock_sharing()
    # Serialize edits to the same document, including concurrent first-time grants.
    await get_db().scalar(select(Document.id).where(Document.id == document_id).with_for_update())
    item = await service.item_record(document_id, revisions=False, contents=False)
    if item is None or not await can_manage(item, scope):
        raise service.DocumentPermissionError("Only the owner can manage sharing")
    await item_actor(document_id, scope, write=True)
    if item.lock_version != expected:
        raise service.DocumentConflictError("Document sharing changed; reload and retry")
    return item


async def update_sharing(document_id: UUID, data: DocumentSharingUpdate, scope: AgentManagementScope) -> DocumentSharing:
    item = await _editable_sharing(document_id, data.expected_lock_version, scope)
    await _update_grant(item, data)
    return await sharing(document_id, scope)


async def _update_grant(item: Document, data: DocumentSharingUpdate) -> None:
    directory = await principal_directory(owner_agent_id=item.owner_agent_id, owner_user_id=item.owner_user_id)
    if data.can_write is not None and not any(p.kind == data.kind and p.id == data.id for p in directory.options):
        raise service.DocumentNotFoundError("Collaborator not found")
    await sharing_inheritance.prepare_own_sharing(item)
    await set_grant(item.share_id, data.kind, data.id, data.can_write)
    if item.visibility != "public":
        item.visibility = "shared" if item.global_access or item.group_access or await service.has_document_grants(item.id) else "private"
    item.lock_version += 1
    await sharing_inheritance.finish_own_sharing(item)
    await service.commit_item_sharing(item)


async def _require_agent_sharing(item: Document, agent_id: int, *, enforce_tool_scope: bool) -> None:
    if enforce_tool_scope:
        await require_document_tool_scope(agent_id, item.id)
    if item.owner_agent_id == agent_id:
        return
    if not enforce_tool_scope or item.owner_agent_id is None:
        raise service.DocumentPermissionError("Only the owner can manage sharing")
    await service.assert_item_access(item, agent_id, write=True)


async def require_agent_sharing_target(item_id: UUID, *, agent_id: int, enforce_tool_scope: bool = False) -> Document:
    """Resolve the target and current authorization, without reading its sharing view."""
    item = await service.item_record(item_id, revisions=False, contents=False)
    if item is None:
        raise service.DocumentNotFoundError("Memory not found")
    if item.node_kind != "document":
        raise service.DocumentPermissionError("Memories are private; sharing belongs to documents")
    await _require_agent_sharing(item, agent_id, enforce_tool_scope=enforce_tool_scope)
    return item


async def agent_sharing(item_id: UUID, *, agent_id: int, enforce_tool_scope: bool = False) -> DocumentSharing:
    """Read recipients as the owner or a scoped agent with document write access."""
    item = await require_agent_sharing_target(item_id, agent_id=agent_id, enforce_tool_scope=enforce_tool_scope)
    return await _sharing_state(item, manage=not item.read_only and not item.source_managed)


async def update_agent_sharing(
    item_id: UUID, *, agent_id: int, kind: Literal["agent", "user", "team"],
    target_id: int, access: Literal["read", "edit", "none"],
    expected_lock_version: int | None = None, document_only: bool = False,
    enforce_tool_scope: bool = False,
) -> DocumentSharing:
    """Update one explicit grant atomically; edits do not grant the right to reshare."""
    await sharing_inheritance.lock_sharing()
    await get_db().scalar(select(Document.id).where(Document.id == item_id).with_for_update())
    item = await service.item_record(item_id)
    if item is None:
        raise service.DocumentNotFoundError("Memory not found")
    if item.node_kind != "document":
        raise service.DocumentConflictError("The selected memory is not a document.")
    if item.read_only or item.source_managed:
        raise service.DocumentPermissionError("Only the owner of an editable item can manage sharing")
    await _require_agent_sharing(item, agent_id, enforce_tool_scope=enforce_tool_scope)
    if expected_lock_version is not None and item.lock_version != expected_lock_version:
        # This check precedes every grant mutation. A stale version (including one
        # invalidated by a content edit) is safe for the model to reload and retry.
        # Do not infer this evidence from a later exception: commit or notification
        # failures can occur after the sharing has already taken effect.
        execution = current_tool_execution()
        if execution is not None:
            execution.outcome = "rejected"
        raise service.DocumentConflictError(
            "Sharing changed; call document_sharing again for the current lock_version, then retry"
        )
    data = DocumentSharingUpdate(
        kind=kind, id=target_id,
        can_write=None if access == "none" else access == "edit",
        expected_lock_version=item.lock_version,
    )
    await _update_grant(item, data)
    refreshed = await service.item_record(item_id, revisions=False, contents=False)
    assert refreshed is not None
    can_manage = refreshed.owner_agent_id == agent_id or (await service.effective_access(refreshed, agent_id)).can_write
    return await _sharing_state(refreshed, manage=can_manage)
