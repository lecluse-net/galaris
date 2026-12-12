"""Relay Rust domain notices until Socket.IO moves to Rust.

Only the HTTP supervisor starts this listener. Python writers already emit
locally and never publish on this channel. PostgreSQL releases NOTIFY at commit.
"""

import asyncio
from collections.abc import Awaitable, Callable
from contextvars import Context
from typing import Any, Literal, Protocol, cast
from uuid import UUID

import asyncpg  # pyright: ignore[reportMissingTypeStubs]
from loguru import logger
from pydantic import BaseModel, ConfigDict, Field, TypeAdapter, ValidationError
from sqlalchemy import and_, or_, select
from sqlalchemy.orm import aliased

from app.agent import Agent, management_scope_for
from core import websocket
from core.database import engine, get_db, get_db_session
from core.user import UserModel

from .models import MemoryItem


class _Strict(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)


class _Update(_Strict):
    id: UUID


class _Delete(_Update):
    survivor: UUID


class _PersonalDelete(_Update):
    personal: bool


class _Invalidate(_Strict):
    agent_id: int = Field(gt=0, le=2_147_483_647)


class _Notice(_Strict):
    room: None


class Update(_Notice):
    name: Literal["memory.update"]
    data: _Update


class Delete(_Notice):
    name: Literal["memory.delete"]
    data: _Delete | _PersonalDelete


class Invalidate(_Notice):
    name: Literal["memory.invalidate"]
    data: _Invalidate


class _TeamScope(_Strict):
    scope: Literal["teams"]


class TeamAccessChanged(_Notice):
    name: Literal["memory.invalidate"]
    data: _TeamScope


class _Document(_Update):
    node_kind: Literal["document"]


class _DocumentVersion(_Document):
    owner_agent_id: int | None
    owner_user_id: int | None
    revision: int = Field(gt=0, le=2_147_483_647)
    lock_version: int = Field(gt=0, le=2_147_483_647)


class _DocumentMetadata(_DocumentVersion):
    media_type: str
    content_profile: Literal["document", "rich-text"]
    content_profile_version: int | None


class DocumentCreated(_Notice):
    name: Literal["document.create"]
    data: _DocumentMetadata


class DocumentUpdated(_Notice):
    name: Literal["document.update"]
    data: _Document | _DocumentMetadata | _DocumentVersion


class ProjectInvalidated(_Notice):
    name: Literal["project.invalidate"]
    data: _Strict


class DocumentInvalidated(_Notice):
    name: Literal["document.invalidate"]
    data: _Strict


class _Classification(_Strict):
    user_id: int = Field(gt=0, le=2_147_483_647)
    tag_ids: list[UUID] = Field(max_length=100)
    document_ids: list[UUID] = Field(max_length=100)
    tags_changed: bool
    list_changed: bool


class DocumentClassified(_Notice):
    name: Literal["document.classification"]
    data: _Classification


class _ProcessState(_Update):
    status: Literal["queued", "running", "waiting", "success", "error", "cancelled"]


class _ProcessTombstone(_Update):
    launcher_agent_id: int = Field(gt=0)


class ProcessStatus(_Notice):
    name: Literal["process_run.create", "process_run.update"]
    data: _ProcessState


class ProcessDeleted(_Notice):
    name: Literal["process_run.delete"]
    data: _ProcessTombstone


class GoalUpdated(_Notice):
    name: Literal["goal.create", "goal.update", "goal.delete"]
    data: _Update


class _GoalRevision(_Update):
    revision: int = Field(gt=0, le=2_147_483_647)


class GoalResumed(_Notice):
    name: Literal["goal.resume"]
    data: _GoalRevision


class GoalSettingsUpdated(_Notice):
    name: Literal["goal_settings.update"]
    data: _Strict


class WorkChanged(_Notice):
    name: Literal["task.update", "task.restore", "task.wake", "task.create", "task.delete"]
    data: _Update


class _TerminalWork(_Update):
    revision: int = Field(gt=0, le=2_147_483_647)


class WorkTerminal(_Notice):
    name: Literal["task.terminal", "task.cancel"]
    data: _TerminalWork


class WorkCleanup(_Notice):
    name: Literal["task.cleanup"]
    data: _Strict


class CallInvalidated(_Notice):
    name: Literal["llm_call.invalidate", "llm_call.delete"]
    data: _Update


class InferenceControl(_Notice):
    name: Literal["llm_inference.control"]
    data: _Update


class _ChatRefresh(_Strict):
    room_id: UUID
    message_id: UUID | None = None
    is_new: bool


class ChatMessageChanged(_Strict):
    name: Literal["chat.message"]
    room: str
    data: _ChatRefresh


class _ChatScope(_Strict):
    user_id: int = Field(gt=0, le=2_147_483_647)


class ChatScopeChanged(_Notice):
    name: Literal["chat.scope_changed"]
    data: _ChatScope


class _Cursor(_ChatScope):
    role_id: int | None = Field(gt=0, le=2_147_483_647)
    room_id: UUID
    message_id: UUID


class ChatReadMarker(_Notice):
    name: Literal["chat.read_marker"]
    data: _Cursor


class LabWake(_Notice):
    name: Literal["lab.wake"]
    data: _Update


type LabWakeDelivery = Callable[[UUID], Awaitable[None]]
type MarkerDelivery = Callable[[int, int | None, UUID, UUID], Awaitable[None]]
type Notice = Update | Delete | Invalidate
type RelayNotice = (
    Notice | TeamAccessChanged | DocumentCreated | DocumentUpdated | GoalUpdated | GoalResumed | GoalSettingsUpdated
    | ProcessStatus | ProcessDeleted | DocumentInvalidated | DocumentClassified | ProjectInvalidated
    | CallInvalidated | InferenceControl | WorkChanged | WorkCleanup | WorkTerminal
    | ChatMessageChanged | ChatScopeChanged | LabWake
)
_notices = TypeAdapter(RelayNotice | ChatReadMarker)


async def authorize(user: UserModel, notice: Notice) -> bool | websocket.AuthorizedEvent:
    """Resolve the current role and live resource. Never forward the internal notice."""
    db = get_db()
    scope = await management_scope_for(user, db)
    active = select(Agent.id).where(Agent.deleted_at.is_(None))
    if not scope.is_global:
        active = active.where(Agent.user_id == user.id)
    if isinstance(notice, Invalidate):
        if await db.scalar(active.where(Agent.id == notice.data.agent_id)) is None:
            return False
        return websocket.AuthorizedEvent({})

    item = MemoryItem
    query = select(
        item.id, item.owner_agent_id, item.owner_user_id, item.node_kind,
        item.memory_revision, item.lock_version, item.memory_media_type, item.memory_content_profile_version,
    ).where(
        item.id == notice.data.id,
        item.node_kind == "memory", item.memory_provider_code == "native",
    )
    if isinstance(notice, Delete):
        query = query.execution_options(include_historized=True).where(
            item.owner_agent_id.in_(active),
            item.deleted_at.is_not(None), item.memory_resource_id == "forgotten",
            item.source_managed.is_(False),
        )
        if isinstance(notice.data, _PersonalDelete):
            if not notice.data.personal:
                return False
            query = query.where(
                item.deleted_by.is_not(None), item.owner_user_id.is_(None),
                item.deletion_protected.is_(False), item.memory_content == "", item.metadata_ == {},
            )
        else:
            # Only a live Contact of the same agent can prove a merge.
            kept = aliased(MemoryItem)
            query = query.where(select(kept.id).where(
                kept.id == notice.data.survivor, kept.owner_agent_id == item.owner_agent_id,
                kept.deleted_at.is_(None), kept.source_managed.is_(True),
                kept.managed_source_kind == "messenger_contact",
                kept.metadata_["merged_contact_item_ids"].contains([str(notice.data.id)]),
            ).exists())
    else:
        from app.topic import Topic

        # The Topic FK constraint binds the ownerless item to its managed
        # source reference. Check the live reverse pointer after commit too.
        public_topic = and_(
            item.managed_source_kind == "topic", item.memory_read_only.is_(True),
            item.owner_agent_id.is_(None), item.owner_user_id.is_(None),
            item.metadata_["evidence_validator"].astext.is_(None),
            select(Topic.id).where(
                Topic.id == item.topic_id, Topic.memory_item_id == item.id, Topic.deleted_at.is_(None),
            ).exists(),
        )
        query = query.where(
            item.deleted_at.is_(None), item.source_managed.is_(True),
            or_(public_topic, and_(item.managed_source_kind == "messenger_contact", item.owner_agent_id.in_(active))),
        )
    row = (await db.execute(query)).one_or_none()
    if row is None:
        return False
    return websocket.AuthorizedEvent({
        "id": str(row[0]), "owner_agent_id": row[1], "owner_user_id": row[2],
        "node_kind": row[3], "revision": row[4], "lock_version": row[5],
        "media_type": row[6], "content_profile": "rich-text", "content_profile_version": row[7],
    })


class _Connection(Protocol):
    async def add_listener(self, channel: str, callback: Callable[[object, int, str, str], None]) -> None: ...
    def is_closed(self) -> bool: ...
    def terminate(self) -> None: ...


_connection: _Connection | None = None
_worker: asyncio.Task[None] | None = None
_marker_worker: asyncio.Task[None] | None = None


async def _deliver_markers(queue: asyncio.Queue[_Cursor], deliver: MarkerDelivery) -> None:
    # Provider I/O must never hold up Socket.IO or Work delivery. Serialize
    # markers so a late provider response cannot reverse a later cursor.
    while True:
        cursor = await queue.get()
        try:
            async with asyncio.timeout(10):
                await deliver(cursor.user_id, cursor.role_id, cursor.room_id, cursor.message_id)
        except Exception as exc:
            logger.warning("Coexistence read marker failed ({})", type(exc).__name__)


async def _dispatch(queue: asyncio.Queue[RelayNotice], lab_wake: LabWakeDelivery | None) -> None:
    while True:
        notice = await queue.get()
        try:
            if isinstance(notice, LabWake):
                if lab_wake is not None:
                    await lab_wake(notice.data.id)
            elif isinstance(notice, ChatMessageChanged):
                room_id = str(notice.data.room_id)
                if notice.data.is_new or notice.room != f"ChatRoom:{room_id}":
                    continue
                # Topic changes and attachment renames only invalidate the authorized room,
                # never forward an unverified message identifier or its content.
                await websocket.receive_worker_event(
                    "chat", "message", {"room_id": room_id, "is_new": False}, "ChatRoom", room_id,
                )
            elif isinstance(notice, ChatScopeChanged):
                # Chat filters by identity and sends an empty refresh to that user.
                await websocket.emit("chat", "scope_changed", {"user_id": notice.data.user_id})
            elif isinstance(notice, (DocumentCreated, DocumentUpdated)):
                payload: dict[str, object] = {"id": str(notice.data.id), "node_kind": "document"}
                if isinstance(notice.data, _DocumentVersion):
                    payload["refresh_metadata"] = True
                    payload["data_only"] = not isinstance(notice.data, _DocumentMetadata)
                    payload["event_revision"] = notice.data.revision
                    payload["event_lock"] = notice.data.lock_version
                await websocket.emit("document", "create" if isinstance(notice, DocumentCreated) else "update", payload)
            elif isinstance(notice, TeamAccessChanged):
                await websocket.emit("memory", "invalidate", {})
            elif isinstance(notice, ProjectInvalidated):
                await websocket.emit("project", "invalidate", {})
            elif isinstance(notice, DocumentInvalidated):
                await websocket.emit("document", "invalidate", {})
            elif isinstance(notice, DocumentClassified):
                # The document event policy checks the current user's identity
                # and document privilege. No title, path or content is admitted.
                if len(notice.data.tag_ids) + len(notice.data.document_ids) <= 100:
                    await websocket.emit("document", "classification", notice.data.model_dump(mode="json"))
            elif isinstance(notice, (ProcessStatus, ProcessDeleted)):
                await websocket.emit("process_run", notice.name.split(".")[1], notice.data.model_dump(mode="json"))
            elif isinstance(notice, GoalUpdated):
                # Goal resolves tracking content only for authorized recipients.
                await websocket.emit("goal", notice.name.split(".")[1], {"id": str(notice.data.id)})
            elif isinstance(notice, GoalResumed):
                from app.goal.facade import resume_referrer_wait

                async with get_db_session():
                    await resume_referrer_wait(notice.data.id, notice.data.revision)
                await websocket.emit("goal", "update", {"id": str(notice.data.id)})
            elif isinstance(notice, GoalSettingsUpdated):
                from app.goal.facade import refresh_runtime_settings

                async with get_db_session():
                    await refresh_runtime_settings()
            elif isinstance(notice, WorkCleanup):
                await websocket.emit("work", "cleanup", {})
            elif isinstance(notice, WorkTerminal):
                from app.work.facade import observe_coexisting_stop

                async with asyncio.timeout(5), get_db_session():
                    await observe_coexisting_stop(notice.data.id, notice.data.revision,
                                                  terminal=notice.name == "task.terminal")
            elif isinstance(notice, WorkChanged):
                from app.work import WorkRead, go_next, work_service

                if notice.name == "task.wake":
                    # The scheduler rechecks eligibility and claims the durable row.
                    go_next(notice.data.id, fast=True)
                    continue
                if notice.name == "task.delete":
                    from app.work.facade import observe_coexisting_deletion

                    async with get_db_session():
                        await observe_coexisting_deletion(notice.data.id)
                    continue
                # The event policy needs the current agent, never trust an owner
                # or a snapshot supplied in the PostgreSQL notification.
                async with get_db_session():
                    work = await work_service.get_by_id(notice.data.id)
                    if work is None or work.deleted_at is not None:
                        continue
                    snapshot = WorkRead.model_validate(work).model_dump(mode="json")
                await websocket.emit("work", notice.name.split(".")[1], snapshot)
            elif isinstance(notice, CallInvalidated):
                # The LLM recipient policy decides which fields can leave the server.
                await websocket.emit("llm_call", notice.name.split(".")[1], {"id": str(notice.data.id)})
            elif isinstance(notice, InferenceControl):
                from app.llm import wake_coexisting_inference
                wake_coexisting_inference(notice.data.id)
            else:
                await websocket.emit("memory", notice.name.split(".")[1], {"projection_notice": notice})
        except Exception as exc:
            logger.warning("Coexistence event delivery failed ({})", type(exc).__name__)


def running() -> bool:
    return (_connection is not None and not _connection.is_closed()
            and _worker is not None and not _worker.done()
            and (_marker_worker is None or not _marker_worker.done()))


async def start(
    *, read_marker: MarkerDelivery | None = None, lab_wake: LabWakeDelivery | None = None,
) -> None:
    global _connection, _worker, _marker_worker
    if running():
        return
    await stop()
    # Allow one full classification batch of 5,000 Documents and linked Goals.
    queue = asyncio.Queue[RelayNotice](maxsize=10_512)
    markers = asyncio.Queue[_Cursor](maxsize=512)

    def receive(_db: object, _pid: int, _channel: str, payload: str) -> None:
        # A tree edit carries up to 100 UUIDs, then the native publisher
        # collapses it to an owner-only catalogue refresh.
        if len(payload) > 4_512:
            return
        try:
            notice = _notices.validate_json(payload)
            if isinstance(notice, ChatReadMarker):
                if read_marker is not None:
                    markers.put_nowait(notice.data)
            else:
                queue.put_nowait(notice)
        except ValidationError:
            return
        except asyncio.QueueFull:
            logger.warning("Coexistence event relay queue full")

    # LISTEN is connection-scoped and must never return to the request pool.
    url = engine.url.set(drivername="postgresql")
    _connection = cast(_Connection, await cast(Any, asyncpg).connect(
        url.render_as_string(hide_password=False), timeout=3,
        server_settings={"application_name": "contact-event-relay"},
    ))
    try:
        await _connection.add_listener("galaris_realtime", receive)
        _worker = asyncio.create_task(_dispatch(queue, lab_wake), name="contact-event-relay", context=Context())
        if read_marker is not None:
            _marker_worker = asyncio.create_task(
                _deliver_markers(markers, read_marker), name="chat-provider-read-markers", context=Context(),
            )
    except BaseException:
        await stop()
        raise


async def stop() -> None:
    global _connection, _worker, _marker_worker
    if _connection is not None:
        _connection.terminate()
        _connection = None
    if _worker is not None:
        _worker.cancel()
        await asyncio.gather(_worker, return_exceptions=True)
        _worker = None
    if _marker_worker is not None:
        _marker_worker.cancel()
        await asyncio.gather(_marker_worker, return_exceptions=True)
        _marker_worker = None
