"""Administration API for global thematic dossiers."""

from uuid import UUID

from fastapi import APIRouter, HTTPException, Query, status

from core.authorize import Privileges, authorize, check_privilege
from core.user import get_user_record
from core.database import get_db
from app.memory import MemoryNotFoundError, MemoryConflictError, MemoryPermissionError
from app.document import DocumentNotFoundError, DocumentConflictError, DocumentPermissionError
from app.document import DocumentTopicBranch, DocumentTopicMove
from app.document import DocumentTopicBatch
from app.dataset.facade import DatasetNotFoundError, DatasetConflictError, DatasetPermissionError
from app.agent import current_management_scope
from app.connection.facade import get_connection

from . import service
from .schemas import (
    TopicContentRead,
    TopicCreate,
    TopicLinkedMemoryRead,
    TopicMergeRequest,
    TopicMutationResult,
    TopicPage,
    TopicRead,
    TopicRef,
    TopicResourceKind,
    TopicResourceAssignmentWrite,
    TopicResourceAssignmentRead,
    TopicSplitRequest,
    TopicUpdate,
)


router = APIRouter(prefix="/topics", tags=["topics"])


async def _require_global_scope() -> None:
    if not (await current_management_scope()).is_global:
        raise HTTPException(
            status_code=status.HTTP_403_FORBIDDEN,
            detail="Global Agent management is required",
        )


@router.get("", response_model=TopicPage)
@authorize(privileges=[Privileges.TOPIC_ACCESS, Privileges.TOPIC_EDIT])
async def read_topics(
    skip: int = Query(default=0, ge=0),
    limit: int = Query(default=50, ge=1, le=500),
    q: str | None = Query(default=None, max_length=500),
    month: str | None = Query(default=None, pattern=r"^\d{4}-(0[1-9]|1[0-2])$"),
) -> TopicPage:
    scope = await current_management_scope()
    return await service.list_page(
        skip=skip,
        limit=limit,
        search=q,
        month=month,
        agent_ids=scope.agent_ids,
        resource_scope=scope,
    )


@router.get("/conversation", response_model=list[TopicRead])
@authorize(privileges=[Privileges.TOPIC_ACCESS, Privileges.TOPIC_EDIT])
async def read_conversation_topics(
    connection_id: int = Query(gt=0),
    room_id: str = Query(min_length=1, max_length=512),
) -> list[TopicRead]:
    connection = await get_connection(connection_id)
    scope = await current_management_scope()
    if connection is None or not scope.allows(connection.agent_id):
        raise HTTPException(status_code=404, detail="Conversation not found")
    return await service.list_for_conversation(
        connection_id=connection_id, room_id=room_id
    )


@router.get("/keywords", response_model=list[str])
@authorize(privileges=[Privileges.TOPIC_ACCESS, Privileges.TOPIC_EDIT])
async def read_topic_keywords() -> list[str]:
    return await service.list_keywords()


@router.get("/refs", response_model=list[TopicRef])
@authorize(
    privileges=[Privileges.WORK_ACCESS, Privileges.WORK_EDIT, Privileges.TOPIC_ACCESS, Privileges.TOPIC_EDIT,
        Privileges.CONVERSATION_ACCESS, Privileges.CONVERSATION_CONTROL,
        Privileges.VOICE_HISTORY_ACCESS, Privileges.VOICE_HISTORY_CONTROL,
        Privileges.CHAT_ACCESS, Privileges.DOCUMENT_ACCESS, Privileges.DOCUMENT_EDIT, Privileges.DOCUMENT_ADMIN,
        Privileges.MEMORY_ACCESS, Privileges.MEMORY_EDIT, Privileges.MEMORY_ADMIN,
        Privileges.DATASET_READ, Privileges.DATASET_EDIT, Privileges.DATASET_ADMIN]
)
async def read_topic_refs(
    ids: list[UUID] = Query(default_factory=list, max_length=500),
) -> list[TopicRef]:
    """Resolve badge labels in one bounded request without loading Topic analytics."""

    return await service.list_refs(set(ids))


@router.post("", response_model=TopicRead, status_code=status.HTTP_201_CREATED)
@authorize(privileges=Privileges.TOPIC_EDIT)
async def create_topic(data: TopicCreate) -> TopicRead:
    await _require_global_scope()
    return await service.create(data)


@router.get("/document-library", response_model=list[DocumentTopicBranch])
@authorize(privileges=[Privileges.DOCUMENT_ACCESS, Privileges.DOCUMENT_EDIT, Privileges.DOCUMENT_ADMIN])
async def read_document_topics() -> list[DocumentTopicBranch]:
    return await service.document_library(await current_management_scope())


@router.post("/documents/classification-batch", status_code=204)
@authorize(privileges=[Privileges.TOPIC_EDIT])
async def move_document_classifications(data: DocumentTopicBatch) -> None:
    scope = await current_management_scope()
    if not await check_privilege(await get_user_record(scope.user_id), [Privileges.DOCUMENT_EDIT, Privileges.DOCUMENT_ADMIN], get_db()):
        raise HTTPException(403, "Document editing is required")
    try:
        await service.move_library_documents(data, scope)
    except (DocumentNotFoundError, service.TopicNotFoundError) as exc:
        await get_db().rollback()
        raise HTTPException(404, str(exc)) from exc
    except DocumentPermissionError as exc:
        await get_db().rollback()
        raise HTTPException(403, str(exc)) from exc
    except DocumentConflictError as exc:
        await get_db().rollback()
        raise HTTPException(409, str(exc)) from exc
    except ValueError as exc:
        await get_db().rollback()
        raise HTTPException(400, str(exc)) from exc


@router.put("/documents/{identity}/classification", status_code=204)
@authorize(privileges=Privileges.TOPIC_EDIT)
async def move_library_document(identity: UUID, data: DocumentTopicMove) -> None:
    scope = await current_management_scope()
    user = await get_user_record(scope.user_id)
    if not await check_privilege(user, [Privileges.DOCUMENT_EDIT, Privileges.DOCUMENT_ADMIN], get_db()):
        raise HTTPException(status_code=403, detail="Document editing is required")
    try:
        await service.move_library_document(identity, data, scope)
    except (DocumentNotFoundError, service.TopicNotFoundError) as exc:
        await get_db().rollback()
        raise HTTPException(404, detail=str(exc)) from exc
    except DocumentPermissionError as exc:
        await get_db().rollback()
        raise HTTPException(403, detail=str(exc)) from exc
    except DocumentConflictError as exc:
        await get_db().rollback()
        raise HTTPException(409, detail=str(exc)) from exc


@router.put("/resources/{kind}/{identity}", response_model=TopicResourceAssignmentRead)
@authorize(privileges=Privileges.TOPIC_EDIT)
async def change_resource_topic(kind: TopicResourceKind, identity: UUID, data: TopicResourceAssignmentWrite) -> TopicResourceAssignmentRead:
    scope = await current_management_scope()
    user = await get_user_record(scope.user_id)
    required = (Privileges.DOCUMENT_EDIT, Privileges.DOCUMENT_ADMIN) if kind == "document" else (Privileges.DATASET_EDIT, Privileges.DATASET_ADMIN)
    if not any([await check_privilege(user, privilege, get_db()) for privilege in required]):
        raise HTTPException(status_code=403, detail="Resource editing is required")
    try:
        return await service.change_resource_topic(kind, identity, data, scope)
    except (MemoryNotFoundError, DocumentNotFoundError, DatasetNotFoundError, service.TopicNotFoundError) as exc:
        raise HTTPException(status_code=404, detail=str(exc)) from exc
    except (MemoryPermissionError, DocumentPermissionError, DatasetPermissionError) as exc:
        raise HTTPException(status_code=403, detail=str(exc)) from exc
    except (MemoryConflictError, DocumentConflictError, DatasetConflictError) as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from exc


def _mutation_error(exc: Exception) -> HTTPException:
    if isinstance(exc, service.TopicNotFoundError):
        return HTTPException(status_code=status.HTTP_404_NOT_FOUND, detail=str(exc))
    return HTTPException(status_code=status.HTTP_409_CONFLICT, detail=str(exc))


@router.get("/{topic_id}/memories", response_model=list[TopicLinkedMemoryRead])
@authorize(privileges=Privileges.TOPIC_EDIT)
async def read_topic_memories(topic_id: UUID) -> list[TopicLinkedMemoryRead]:
    try:
        scope = await current_management_scope()
        user = await get_user_record(scope.user_id)
        if not await check_privilege(user, [Privileges.MEMORY_ACCESS, Privileges.MEMORY_EDIT, Privileges.MEMORY_ADMIN], get_db()):
            return []
        return await service.list_linked_memories_in_scope(
            topic_id,
            agent_ids=scope.agent_ids,
        )
    except service.TopicNotFoundError as exc:
        raise _mutation_error(exc) from exc


@router.get("/{topic_id}/content", response_model=TopicContentRead)
@authorize(privileges=[Privileges.TOPIC_ACCESS, Privileges.TOPIC_EDIT])
async def read_topic_content(
    topic_id: UUID,
    limit: int = Query(default=50, ge=1, le=500),
) -> TopicContentRead:
    try:
        scope = await current_management_scope()
        user = await get_user_record(scope.user_id)
        domains = {
            "work_items": [Privileges.WORK_ACCESS, Privileges.WORK_EDIT],
            "text": [Privileges.CONVERSATION_ACCESS, Privileges.CONVERSATION_CONTROL],
            "voice": [Privileges.VOICE_HISTORY_ACCESS, Privileges.VOICE_HISTORY_CONTROL],
            "memories": [Privileges.MEMORY_ACCESS, Privileges.MEMORY_EDIT, Privileges.MEMORY_ADMIN],
            "documents": [Privileges.DOCUMENT_ACCESS, Privileges.DOCUMENT_EDIT, Privileges.DOCUMENT_ADMIN],
            "datasets": [Privileges.DATASET_READ, Privileges.DATASET_EDIT, Privileges.DATASET_ADMIN],
        }
        allowed = frozenset([name for name, codes in domains.items() if await check_privilege(user, codes, get_db())])
        return await service.get_content(
            topic_id,
            limit=limit,
            agent_ids=scope.agent_ids,
            resource_scope=scope,
            allowed_sections=allowed,
        )
    except service.TopicNotFoundError as exc:
        raise _mutation_error(exc) from exc


@router.put("/{topic_id}", response_model=TopicRead)
@authorize(privileges=Privileges.TOPIC_EDIT)
async def update_topic(topic_id: UUID, data: TopicUpdate) -> TopicRead:
    try:
        await _require_global_scope()
        return await service.update_topic(topic_id, data)
    except HTTPException:
        raise
    except (service.TopicNotFoundError, service.TopicConflictError) as exc:
        raise _mutation_error(exc) from exc


@router.post("/{topic_id}/merge", response_model=TopicMutationResult)
@authorize(privileges=Privileges.TOPIC_EDIT)
async def merge_topic(
    topic_id: UUID, data: TopicMergeRequest
) -> TopicMutationResult:
    try:
        await _require_global_scope()
        return await service.merge(topic_id, data.target_topic_id)
    except HTTPException:
        raise
    except (service.TopicNotFoundError, service.TopicConflictError) as exc:
        raise _mutation_error(exc) from exc


@router.post(
    "/{topic_id}/split",
    response_model=TopicMutationResult,
    status_code=status.HTTP_201_CREATED,
)
@authorize(privileges=Privileges.TOPIC_EDIT)
async def split_topic(
    topic_id: UUID, data: TopicSplitRequest
) -> TopicMutationResult:
    try:
        await _require_global_scope()
        return await service.split(topic_id, data)
    except HTTPException:
        raise
    except (service.TopicNotFoundError, service.TopicConflictError) as exc:
        raise _mutation_error(exc) from exc


@router.delete("/{topic_id}", status_code=status.HTTP_204_NO_CONTENT)
@authorize(privileges=Privileges.TOPIC_EDIT)
async def delete_topic(topic_id: UUID) -> None:
    await _require_global_scope()
    if not await service.delete_topic(topic_id):
        raise HTTPException(status_code=404, detail="Topic not found")


@router.get("/{topic_id}", response_model=TopicRead)
@authorize(privileges=[Privileges.TOPIC_ACCESS, Privileges.TOPIC_EDIT])
async def read_topic(topic_id: UUID) -> TopicRead:
    topic = await service.get(topic_id)
    if topic is None:
        raise HTTPException(status_code=404, detail="Topic not found")
    return topic
