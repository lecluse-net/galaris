"""Document notifications retain live ACL admission and private classification."""
from collections.abc import Mapping, Sequence
from typing import Any
from uuid import UUID
from sqlalchemy import or_, select
from app.agent import management_scope_for
from core import websocket
from core.database import get_db
from core.user import UserModel
from .models import Document
from .access import human_document_clause, readable_item_for_agents_clause


class DocumentRoom(websocket.BaseRoom):
    """A document's live room uses the same admission as global notifications."""


async def _room_authorized(user_id: int, document_id: str) -> bool:
    from core.user import get_user_record
    user = await get_user_record(user_id)
    if user is None:
        return False
    return await _authorize(user, "read", {"id": document_id}) is True


async def _authorize(user: UserModel, action: str, data: Mapping[str, Any]) -> bool | websocket.AuthorizedEvent:
    if action == "classification":
        return data.get("user_id") == user.id
    if action == "invalidate" and not data:
        return True
    scope=await management_scope_for(user, get_db())
    permitted = or_(readable_item_for_agents_clause(scope.agent_ids), human_document_clause(user.id))
    identity = UUID(str(data["id"]))
    if action in {"create", "update"} and data.get("refresh_metadata") is True:
        row = (await get_db().execute(select(
            Document.owner_agent_id, Document.owner_user_id, Document.revision, Document.lock_version,
            Document.media_type, Document.deletion_protected, Document.content_profile_version,
            Document.document_format,
        ).where(Document.id == identity, permitted))).one_or_none()
        if row is None:
            return False
        # A burst of metadata-only edits can advance the lock between
        # commit and delivery. Keep the event's version within this revision,
        # without trusting identity, ownership or content from the notice.
        lock = row[3]
        event_lock = data.get("event_lock")
        if data.get("event_revision") == row[2] and isinstance(event_lock, int) and row[2] <= event_lock <= lock:
            lock = event_lock
        payload: dict[str, Any] = {
            "id": str(identity), "node_kind": "document", "owner_agent_id": row[0],
            "owner_user_id": row[1], "revision": row[2], "lock_version": lock,
        }
        if data.get("data_only") is True:
            if row[7] != "data":
                return False
        else:
            payload.update(media_type=row[4], content_profile="rich-text" if row[5] else "document",
                           content_profile_version=row[6])
        return websocket.AuthorizedEvent(payload)
    return await get_db().scalar(select(Document.id).where(Document.id == identity, permitted)) is not None


def register_events() -> None:
    websocket.register_resource_room("document", DocumentRoom,
        required_privileges=("DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"),
        authorize=_room_authorized)
    websocket.register_event_authorization("document", _authorize)


async def emit_classification(user_id: int, *, tag_ids: Sequence[UUID] = (), document_ids: Sequence[UUID] = (), tags_changed: bool = False, list_changed: bool = False) -> None:
    if get_db().info.pop("document_sharing_changed", False):
        await websocket.emit("document", "invalidate", {})
    await websocket.emit("document", "classification", {"user_id":user_id,"tag_ids":[str(v) for v in tag_ids],"document_ids":[str(v) for v in document_ids],"tags_changed":tags_changed,"list_changed":list_changed})
    from .document_structure import flush_projection_changes
    await flush_projection_changes()
