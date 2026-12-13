"""Virtual business projections with domain-owned conditional Contact and Skill writes."""

from __future__ import annotations

import json
import hashlib
from dataclasses import dataclass
from collections.abc import Awaitable, Callable
from typing import Any, Literal, cast
from urllib.parse import quote
from uuid import UUID

from fastapi.encoders import jsonable_encoder

from .resource_contracts import (
    ResourceCapability,
    ResourceContext,
    ResourceDescriptor,
    ResourceListing,
    ResourceMutation,
    ResourceSearchHit,
    ResourceSearchResult,
    ResourceRead,
)
from .resource_uri import ResourceUri, ResourceUriError, ResourceRevisionConflict


GalarisResourceKind = Literal[
    "contact",
    "code",
    "work",
    "voice",
    "text",
    "goal",
    "goal_cycle",
    "project_task",
    "agent",
    "process",
    "calendar",
    "topic",
    "skill",
]
_KINDS: tuple[GalarisResourceKind, ...] = (
    "contact",
    "code",
    "work",
    "voice",
    "text",
    "goal",
    "goal_cycle",
    "project_task",
    "agent",
    "process",
    "calendar",
    "topic",
    "skill",
)
_COLLECTION_CAPABILITIES: list[ResourceCapability] = ["info", "list", "search"]
_ITEM_CAPABILITIES: list[ResourceCapability] = ["copy", "info", "read"]
_code_reader: Callable[[UUID, int], Awaitable[dict[str, object] | None]] | None = None
_code_lister: Callable[[int, str, int, int], Awaitable[list[dict[str, object]]]] | None = None
_contact_reader: Callable[[UUID, int], Awaitable[dict[str, object] | None]] | None = None
_contact_lister: Callable[[int, str, int, int], Awaitable[list[dict[str, object]]]] | None = None
_contact_writer: Callable[[UUID, int, bytes, str | None], Awaitable[dict[str, object]]] | None = None
_calendar_reader: Callable[[int, int], Awaitable[dict[str, object] | None]] | None = None
_calendar_lister: Callable[[int, str, int, int], Awaitable[list[dict[str, object]]]] | None = None
_calendar_event_label: Callable[[int, str, frozenset[int] | None], Awaitable[str | None]] | None = None
_topic_reader: Callable[[UUID, int], Awaitable[dict[str, object] | None]] | None = None
_topic_lister: Callable[[int, str, int, int], Awaitable[list[dict[str, object]]]] | None = None


_project_reader: Callable[[int, int, bool], Awaitable[dict[str, object] | None]] | None = None
_project_lister: Callable[[int, str, int, int, bool], Awaitable[list[dict[str, object]]]] | None = None


def register_project_resource_provider(
    reader: Callable[[int, int, bool], Awaitable[dict[str, object] | None]],
    lister: Callable[[int, str, int, int, bool], Awaitable[list[dict[str, object]]]],
) -> None:
    global _project_reader, _project_lister
    _project_reader, _project_lister = reader, lister


async def project_conversation_access(task_id: int, agent_id: int) -> bool:
    """Check both readers via the registered Project provider. Return joint edit access."""
    if _project_reader is not None:
        sender = await _project_reader(task_id, agent_id, True)
        agent = await _project_reader(task_id, agent_id, False) if sender else None
        if sender and agent:
            return sender.get("can_write") is True and agent.get("can_write") is True
    raise PermissionError("Project task unavailable for this conversation.")


def register_topic_resource_provider(
    reader: Callable[[UUID, int], Awaitable[dict[str, object] | None]],
    lister: Callable[[int, str, int, int], Awaitable[list[dict[str, object]]]],
) -> None:
    global _topic_reader, _topic_lister
    _topic_reader, _topic_lister = reader, lister


def register_calendar_resource_provider(
    reader: Callable[[int, int], Awaitable[dict[str, object] | None]],
    lister: Callable[[int, str, int, int], Awaitable[list[dict[str, object]]]],
    *, event_label: Callable[[int, str, frozenset[int] | None], Awaitable[str | None]] | None = None,
) -> None:
    """Bind Calendar-owned, authorized projections without importing the domain."""
    global _calendar_reader, _calendar_lister, _calendar_event_label
    _calendar_reader, _calendar_lister = reader, lister
    _calendar_event_label = event_label


async def calendar_event_label(calendar_id: int, uid: str, agent_ids: frozenset[int] | None) -> str | None:
    if _calendar_event_label is None:
        return None
    return await _calendar_event_label(calendar_id, uid, agent_ids)


def register_contact_resource_provider(
    reader: Callable[[UUID, int], Awaitable[dict[str, object] | None]],
    lister: Callable[[int, str, int, int], Awaitable[list[dict[str, object]]]],
    writer: Callable[[UUID, int, bytes, str | None], Awaitable[dict[str, object]]] | None = None,
) -> None:
    """Bind Contact-owned queries without a reverse dependency on Contacts."""
    global _contact_reader, _contact_lister, _contact_writer
    _contact_reader, _contact_lister = reader, lister
    _contact_writer = writer


def register_code_resource_provider(
    reader: Callable[[UUID, int], Awaitable[dict[str, object] | None]],
    lister: Callable[[int, str, int, int], Awaitable[list[dict[str, object]]]],
) -> None:
    global _code_reader, _code_lister
    _code_reader, _code_lister = reader, lister


@dataclass(frozen=True, slots=True)
class _Route:
    kind: GalarisResourceKind | None
    identifier: UUID | str | None = None
    goal_cycles_for: UUID | None = None
    avatar: bool = False

    @property
    def is_collection(self) -> bool:
        return self.identifier is None


def _route(reference: ResourceUri) -> _Route:
    if reference.scheme != "galaris":
        raise ResourceUriError("Expected a galaris:// resource URI.")
    segments = reference.segments
    if not segments:
        return _Route(kind=None)
    raw_kind = "process" if segments[0] == "processes" else segments[0]
    if raw_kind == "documentation":
        raise PermissionError("Official Galaris documentation is read-only; use documentation_search or file_read.")
    if raw_kind not in _KINDS:
        raise ResourceUriError(
            "galaris:// supports contact, code, work, voice, text, goal, goal_cycle, project_task, agent, process, calendar, topic, and skill."
        )
    kind = raw_kind
    if len(segments) == 1 and reference.is_collection:
        return _Route(kind=kind)
    if (
        (kind == "goal" and len(segments) == 3 and segments[2] == "cycles"
         or kind in {"goal", "goal_cycle"} and len(segments) == 2)
        and reference.is_collection
    ):
        try:
            return _Route(kind="goal_cycle", goal_cycles_for=UUID(segments[1]))
        except ValueError as exc:
            raise ResourceUriError("A Goal cycles folder requires a Goal UUID.") from exc
    avatar = kind == "agent" and len(segments) == 3 and segments[2] == "avatar"
    if len(segments) < 2 or (len(segments) != 2 and not avatar) or reference.is_collection:
        raise ResourceUriError(
            f"galaris://{kind}/ requires a collection or one exact identifier."
        )
    if kind in {"agent", "calendar", "project_task"}:
        if not segments[1].isdecimal() or int(segments[1]) < 1:
            raise ResourceUriError(f"galaris://{kind}/ requires a positive integer.")
        return _Route(kind=kind, identifier=segments[1], avatar=avatar)
    if kind == "process":
        workflow_id = segments[1].strip()
        if not workflow_id or len(workflow_id) > 255:
            raise ResourceUriError(
                "galaris://process/ requires a workflow ID of at most 255 characters."
            )
        return _Route(kind=kind, identifier=workflow_id)
    try:
        return _Route(kind=kind, identifier=UUID(segments[1]))
    except ValueError as exc:
        raise ResourceUriError(f"galaris://{kind}/ requires a valid UUID.") from exc


def _json(payload: object, *, exclude_none: bool = True) -> str:
    return json.dumps(
        jsonable_encoder(payload, exclude_none=exclude_none),
        ensure_ascii=False,
        indent=2,
        default=str,
    )


def _listing_offset(cursor: str | None) -> int:
    if cursor is None or not cursor.strip():
        return 0
    try:
        offset = int(cursor)
    except ValueError as exc:
        raise ResourceUriError("Invalid galaris:// listing cursor.") from exc
    if offset < 0:
        raise ResourceUriError("Invalid galaris:// listing cursor.")
    return offset


def _item_name(kind: GalarisResourceKind, payload: dict[str, Any]) -> str:
    if kind == "contact":
        return str(payload["display_name"])
    identifier = str(
        (
            payload.get("workflow_id")
            if kind == "process"
            else payload.get("id")
        )
        or "resource"
    )
    if kind in {"work", "code", "calendar"}:
        return str(payload.get("label") or f"Work {identifier}")
    if kind == "text" or kind == "voice":
        round_payload = payload.get("round")
        room_payload = payload.get("room")
        medium = "Voice" if kind == "voice" else "Text"
        if isinstance(room_payload, dict):
            typed_room_payload = cast(dict[str, Any], room_payload)
            if typed_room_payload.get("label"):
                return f"{medium} conversation — {typed_room_payload['label']}"
        if payload.get("room_label"):
            return f"{medium} conversation — {payload['room_label']}"
        if isinstance(round_payload, dict):
            identifier = str(
                cast(dict[str, Any], round_payload).get("id") or identifier
            )
        return f"{medium} conversation round {identifier}"
    if kind == "topic":
        return str(payload.get("title") or f"Topic {identifier}")
    if kind == "project_task":
        return str(payload["title"])
    if kind in {"goal", "agent"}:
        return str(payload.get("title") or f"Goal {identifier}")
    if kind == "process":
        return str(payload.get("label") or f"Process {identifier}")
    sequence = payload.get("sequence")
    return f"{sequence:04d}" if isinstance(sequence, int) else f"Goal cycle {identifier}"


def _item_id(kind: GalarisResourceKind, payload: dict[str, Any]) -> str:
    if kind == "contact":
        return str(payload["memory_item_id"])
    if kind == "process":
        return str(payload.get("native_code") or payload.get("workflow_id") or "")
    if kind in {"text", "voice"} and isinstance(payload.get("round"), dict):
        return str(cast(dict[str, Any], payload["round"]).get("id") or "")
    return str(payload.get("id") or "")


def _item_modified_at(kind: GalarisResourceKind, payload: dict[str, Any]) -> str | None:
    if kind in {"text", "voice"} and isinstance(payload.get("round"), dict):
        round_payload = cast(dict[str, Any], payload["round"])
        return cast(
            str | None,
            round_payload.get("finished_at") or round_payload.get("created_at"),
        )
    return cast(
        str | None,
        payload.get("updated_at")
        or payload.get("finished_at")
        or payload.get("created_at"),
    )


def _descriptor(
    kind: GalarisResourceKind,
    payload: dict[str, Any],
    *,
    include_size: bool = False,
) -> ResourceDescriptor:
    identifier = _item_id(kind, payload)
    if kind == "process" and "/" in identifier:
        raise ResourceUriError(
            "A process workflow ID containing '/' cannot be represented as galaris://."
        )
    encoded_identifier = quote(identifier, safe="!$&'()*+,-.;=@_~:")
    content = _json(payload, exclude_none=kind != "agent") if include_size else ""
    label = _item_name(kind, payload)
    metadata = {
        key: payload[key]
        for key in (
            "status",
            "agent_id",
            "requester_agent_id",
            "goal_id",
            "work_id",
            "service_code",
            "native_code",
        )
        if payload.get(key) is not None
    }
    metadata["label"] = label
    if kind in {"work", "text", "voice"}:
        round_payload = payload.get("round")
        source = cast(dict[str, Any], round_payload) if isinstance(round_payload, dict) else payload
        if isinstance(source.get("created_at"), str):
            metadata["created_at"] = source["created_at"]
    return ResourceDescriptor(
        uri=f"galaris://{'processes' if kind == 'process' and payload.get('native_code') else kind}/{encoded_identifier}",
        name=label if kind in {"contact", "goal_cycle", "calendar", "topic"} else f"{kind}-{identifier}.json",
        media_type=f"application/vnd.galaris.{kind}+json",
        size=len(content.encode("utf-8")) if include_size else None,
        modified_at=_item_modified_at(kind, payload),
        revision=(
            int(payload["revision"])
            if isinstance(payload.get("revision"), int)
            else None
        ),
        etag=str(payload["etag"]) if kind == "contact" and payload.get("etag") else None,
        capabilities=[*_ITEM_CAPABILITIES, "write", "edit"] if kind == "contact" and _contact_writer else list(_ITEM_CAPABILITIES),
        metadata=metadata,
    )


def _collection_descriptor(kind: GalarisResourceKind) -> ResourceDescriptor:
    labels = {
        "contact": "Contacts",
        "work": "Work",
        "voice": "Voice conversations",
        "text": "Text conversations",
        "goal": "Goals",
        "project_task": "Project tasks",
        "agent": "Agent profiles",
        "goal_cycle": "Goal cycles",
        "process": "Processes",
        "code": "Code repositories",
        "calendar": "Calendars",
        "topic": "Topics",
        "skill": "Skills",
    }
    return ResourceDescriptor(
        uri=f"galaris://{'processes' if kind == 'process' else kind}/",
        name=labels[kind],
        label_code=f"collection_{kind}",
        is_collection=True,
        media_type="application/vnd.galaris.collection+json",
        capabilities=list(_COLLECTION_CAPABILITIES),
    )


def _goal_folder(payload: dict[str, Any]) -> ResourceDescriptor:
    return ResourceDescriptor(
        uri=f"galaris://goal/{payload['id']}/",
        name=_item_name("goal", payload), is_collection=True,
        media_type="application/vnd.galaris.collection+json",
        capabilities=list(_COLLECTION_CAPABILITIES),
    )


def _goal_browser_entry(payload: dict[str, Any]) -> ResourceDescriptor:
    entry = _descriptor("goal", payload)
    entry.name = _item_name("goal", payload)
    return entry


async def _goal_listing(
    ctx: ResourceContext, reference: ResourceUri, goal_id: UUID | None, *, offset: int, limit: int,
) -> ResourceListing:
    if goal_id is None:
        goals = await _list_payloads(ctx, "goal", offset=offset, limit=limit + 1)
        entries = [(_goal_browser_entry(goal) if ctx.browser_navigation else _goal_folder(goal)) for goal in goals[:limit]]
        more = len(goals) > limit
        return ResourceListing(uri=str(reference), entries=entries, truncated=more,
            next_cursor=str(offset + len(entries)) if more else None)
    payload = await _read_payload(ctx, "goal", goal_id)
    if payload is None:
        raise FileNotFoundError(str(reference))
    if ctx.browser_navigation:
        return ResourceListing(uri=str(reference), entries=[_goal_browser_entry(payload)] if offset == 0 else [],
            truncated=False, next_cursor=None,
            ancestors=[ResourceDescriptor(uri="galaris://", name="Galaris", label_code="scheme_galaris", is_collection=True,
                capabilities=list(_COLLECTION_CAPABILITIES)), _collection_descriptor("goal"), _goal_folder(payload)])
    from app.goal import list_goal_cycle_resources

    available = limit - (1 if offset == 0 else 0)
    cycles = await list_goal_cycle_resources(actor_agent_id=ctx.agent_id, goal_id=goal_id,
        offset=max(0, offset - 1), limit=available + 1, order="sequence")
    entries: list[ResourceDescriptor] = []
    if offset == 0:
        goal = _descriptor("goal", payload)
        goal.name = _item_name("goal", payload)
        goal.metadata["sort_order"] = 0
        entries.append(goal)
    for cycle in cycles[:available]:
        entry = _descriptor("goal_cycle", cycle)
        entry.metadata["sort_order"] = cycle["sequence"]
        entries.append(entry)
    more = len(cycles) > available
    return ResourceListing(uri=str(reference), entries=entries, truncated=more,
        next_cursor=str(offset + len(entries)) if more else None,
        ancestors=[ResourceDescriptor(uri="galaris://", name="Galaris", label_code="scheme_galaris", is_collection=True,
            capabilities=list(_COLLECTION_CAPABILITIES)), _collection_descriptor("goal"), _goal_folder(payload)])


async def _can_access_skills(ctx: ResourceContext) -> bool:
    return True  # Usage reads are independent of management delegation.


async def _read_payload(
    ctx: ResourceContext,
    kind: GalarisResourceKind,
    identifier: UUID | str,
    *, native_process: bool = False,
) -> dict[str, Any] | None:
    if kind == "calendar":
        return await _calendar_reader(int(str(identifier)), ctx.agent_id) if _calendar_reader is not None else None
    if kind == "project_task":
        return await _project_reader(int(str(identifier)), ctx.agent_id, ctx.browser_navigation) if _project_reader is not None else None
    if kind == "topic":
        assert isinstance(identifier, UUID)
        return await _topic_reader(identifier, ctx.agent_id) if _topic_reader is not None else None
    if kind == "contact":
        assert isinstance(identifier, UUID)
        return await _contact_reader(identifier, ctx.agent_id) if _contact_reader is not None else None
    if kind == "code":
        assert isinstance(identifier, UUID)
        return await _code_reader(identifier, ctx.agent_id) if _code_reader is not None else None
    if kind == "agent":
        from app.agent import read_agent_resource
        return await read_agent_resource(int(str(identifier)), actor_agent_id=ctx.agent_id)
    if kind == "work":
        from app.work import read_work_resource

        assert isinstance(identifier, UUID)
        return await read_work_resource(identifier, actor_agent_id=ctx.agent_id,
            allow_delegation=not ctx.browser_navigation)
    if kind == "text" or kind == "voice":
        from app.conversation import read_conversation_round_resource

        assert isinstance(identifier, UUID)
        return await read_conversation_round_resource(
            identifier,
            actor_agent_id=ctx.agent_id,
            medium=kind,
        )
    if kind == "goal":
        from app.goal import read_goal_resource

        assert isinstance(identifier, UUID)
        return await read_goal_resource(identifier, actor_agent_id=ctx.agent_id)
    if kind == "process":
        from app.process import read_process_resource

        assert isinstance(identifier, str)
        if native_process:
            return await read_process_resource(identifier, actor_agent_id=ctx.agent_id, native=True,
                management_scope=ctx.management_scope)
        return await read_process_resource(
            identifier,
            actor_agent_id=ctx.agent_id,
        )
    from app.goal import read_goal_cycle_resource

    assert isinstance(identifier, UUID)
    return await read_goal_cycle_resource(identifier, actor_agent_id=ctx.agent_id)


async def _list_payloads(
    ctx: ResourceContext,
    kind: GalarisResourceKind,
    *,
    query: str = "",
    offset: int = 0,
    limit: int = 100,
    goal_id: UUID | None = None,
) -> list[dict[str, Any]]:
    if kind == "calendar":
        return await _calendar_lister(ctx.agent_id, query, offset, limit) if _calendar_lister is not None else []
    if kind == "project_task":
        return await _project_lister(ctx.agent_id, query, offset, limit, ctx.browser_navigation) if _project_lister is not None else []
    if kind == "topic":
        return await _topic_lister(ctx.agent_id, query, offset, limit) if _topic_lister is not None else []
    if kind == "contact":
        return await _contact_lister(ctx.agent_id, query, offset, limit) if _contact_lister is not None else []
    if kind == "code":
        return await _code_lister(ctx.agent_id, query, offset, limit) if _code_lister is not None else []
    if kind == "agent":
        from app.agent import list_agent_resources
        return await list_agent_resources(actor_agent_id=ctx.agent_id, query=query, offset=offset, limit=limit)
    if kind == "work":
        from app.work import list_work_resources

        return await list_work_resources(
            actor_agent_id=ctx.agent_id,
            allow_delegation=not ctx.browser_navigation,
            query=query,
            offset=offset,
            limit=limit,
        )
    if kind == "text" or kind == "voice":
        from app.conversation import list_conversation_round_resources

        return await list_conversation_round_resources(
            actor_agent_id=ctx.agent_id,
            medium=kind,
            query=query,
            offset=offset,
            limit=limit,
        )
    if kind == "goal":
        from app.goal import list_goal_resources

        return await list_goal_resources(
            actor_agent_id=ctx.agent_id,
            query=query,
            offset=offset,
            limit=limit,
        )
    if kind == "process":
        from app.process import list_process_resources

        if ctx.management_scope is not None:
            return await list_process_resources(actor_agent_id=ctx.agent_id, query=query, offset=offset,
                limit=limit, management_scope=ctx.management_scope)
        return await list_process_resources(
            actor_agent_id=ctx.agent_id,
            query=query,
            offset=offset,
            limit=limit,
        )
    from app.goal import list_goal_cycle_resources

    return await list_goal_cycle_resources(
        actor_agent_id=ctx.agent_id,
        goal_id=goal_id,
        query=query,
        offset=offset,
        limit=limit,
    )


async def galaris_resource_info(
    ctx: ResourceContext,
    reference: ResourceUri,
) -> ResourceDescriptor:
    if reference.segments[:1] == ("skill",):
        from . import skill_provider
        return await skill_provider.info(ctx, reference)
    if reference.segments[:1] == ("documentation",):
        from . import documentation_provider
        return await documentation_provider.info(ctx, reference)
    route = _route(reference)
    if route.avatar:
        descriptor, _content = await galaris_avatar_file(ctx, reference)
        return descriptor
    if route.kind is None:
        capabilities = list(_COLLECTION_CAPABILITIES)
        from app.skill import can_manage_skill_resources
        if await can_manage_skill_resources(ctx.agent_id):
            capabilities.append("create")
        return ResourceDescriptor(
            uri="galaris://",
            name="Galaris",
            label_code="scheme_galaris",
            is_collection=True,
            media_type="application/vnd.galaris.collection+json",
            capabilities=capabilities,
        )
    if route.is_collection:
        if route.goal_cycles_for is not None and len(reference.segments) == 2:
            payload = await _read_payload(ctx, "goal", route.goal_cycles_for)
            if payload is None:
                raise FileNotFoundError(str(reference))
            return _goal_folder(payload)
        descriptor = _collection_descriptor(route.kind)
        if route.goal_cycles_for is not None:
            descriptor.uri = f"galaris://goal/{route.goal_cycles_for}/cycles/"
            descriptor.name = "Goal cycles"
        return descriptor
    assert route.identifier is not None
    payload = await _read_payload(ctx, route.kind, route.identifier, native_process=reference.segments[:1] == ("processes",))
    if payload is None:
        raise FileNotFoundError(str(reference))
    return _descriptor(route.kind, payload, include_size=True)


def is_agent_avatar_resource(reference: ResourceUri) -> bool:
    return (reference.scheme == "galaris" and len(reference.segments) == 3
            and reference.segments[0] == "agent" and reference.segments[2] == "avatar")


async def galaris_avatar_file(ctx: ResourceContext, reference: ResourceUri) -> tuple[ResourceDescriptor, bytes]:
    """Keep Agent's read policy in its domain, and binary transfers in file-share."""
    from app.agent import read_agent_avatar_resource

    route = _route(reference)
    if not route.avatar or route.identifier is None:
        raise ResourceUriError("Expected galaris://agent/<id>/avatar.")
    avatar = await read_agent_avatar_resource(int(str(route.identifier)), actor_agent_id=ctx.agent_id)
    if avatar is None:
        raise FileNotFoundError(str(reference))
    content, media_type = avatar
    extension = {"image/jpeg": "jpg", "image/png": "png", "image/gif": "gif", "image/webp": "webp"}[media_type]
    return ResourceDescriptor(uri=str(reference), name=f"agent-{route.identifier}-avatar.{extension}",
        media_type=media_type, size=len(content), checksum=hashlib.sha256(content).hexdigest(),
        capabilities=list(_ITEM_CAPABILITIES)), content


async def galaris_resource_list(
    ctx: ResourceContext,
    reference: ResourceUri,
    *,
    max_entries: int,
    cursor: str | None = None,
) -> ResourceListing:
    if reference.segments[:1] == ("skill",):
        from . import skill_provider
        return await skill_provider.listing(ctx, reference, max_entries=max_entries, cursor=cursor)
    if reference.segments[:1] == ("documentation",):
        from . import documentation_provider
        return await documentation_provider.list_pages(ctx, reference, max_entries=max_entries, cursor=cursor)
    route = _route(reference)
    offset = _listing_offset(cursor)
    if route.kind is None:
        skill_access = await _can_access_skills(ctx)
        visible_kinds: tuple[GalarisResourceKind, ...] = tuple(
            kind for kind in _KINDS if kind != "goal_cycle" and (skill_access or kind != "skill")
        )
        from app.services import has_documentation_access
        from .documentation_provider import collection_descriptor
        entries = [_collection_descriptor(kind) for kind in visible_kinds]
        if await has_documentation_access(ctx.agent_id):
            entries.append(collection_descriptor())
        selected = entries[offset : offset + max_entries]
        next_offset = offset + len(selected)
        truncated = next_offset < len(entries)
        return ResourceListing(
            uri="galaris://",
            entries=selected,
            truncated=truncated,
            next_cursor=str(next_offset) if truncated else None,
        )
    if not route.is_collection:
        raise ResourceUriError("file_list requires a galaris:// collection URI.")
    limit = max(1, min(max_entries, 500))
    if ctx.browser_navigation and route.kind == "goal_cycle" and not (
        reference.segments[:1] == ("goal",) and len(reference.segments) == 2
    ):
        return ResourceListing(uri=str(reference), entries=[], truncated=False, next_cursor=None)
    if route.kind == "goal" or route.kind == "goal_cycle" and len(reference.segments) <= 2:
        return await _goal_listing(ctx, reference, route.goal_cycles_for, offset=offset, limit=limit)
    if route.kind == "process" and reference.segments[:1] == ("processes",):
        # The first row is a real subcollection; subsequent cursors address definitions.
        available = limit - (1 if offset == 0 else 0)
        payloads = await _list_payloads(ctx, "process", offset=max(0, offset - 1), limit=available + 1)
        entries = ([ResourceDescriptor(uri="galaris://processes/runs/", name="Runs", label_code="collection_runs", is_collection=True,
            capabilities=["info", "list", "search"])] if offset == 0 else [])
        entries.extend(_descriptor("process", item) for item in payloads[:available])
        return ResourceListing(uri=str(reference), entries=entries, truncated=len(payloads) > available,
            next_cursor=str(offset + len(entries)) if len(payloads) > available else None)
    payloads = await _list_payloads(
        ctx,
        route.kind,
        offset=offset,
        limit=limit + 1,
        goal_id=route.goal_cycles_for,
    )
    uri = str(reference)
    return ResourceListing(
        uri=uri,
        entries=[_descriptor(route.kind, item) for item in payloads[:limit]],
        truncated=len(payloads) > limit,
        next_cursor=str(offset + limit) if len(payloads) > limit else None,
    )


async def galaris_resource_read(
    ctx: ResourceContext,
    reference: ResourceUri,
    *,
    offset: int,
    max_chars: int,
) -> ResourceRead:
    if reference.segments[:1] == ("skill",):
        from . import skill_provider
        return await skill_provider.read(ctx, reference, offset=offset, max_chars=max_chars)
    if reference.segments[:1] == ("documentation",):
        from . import documentation_provider
        return await documentation_provider.read(ctx, reference, offset=offset, max_chars=max_chars)
    route = _route(reference)
    if route.kind is None or route.is_collection or route.identifier is None:
        raise ResourceUriError("file_read requires one exact galaris:// resource.")
    payload = await _read_payload(ctx, route.kind, route.identifier, native_process=reference.segments[:1] == ("processes",))
    if payload is None:
        raise FileNotFoundError(str(reference))
    content = _json(payload, exclude_none=route.kind != "agent")
    start = max(0, min(offset, len(content)))
    end = min(len(content), start + max_chars)
    return ResourceRead(
        uri=str(reference),
        content=content[start:end],
        start=start,
        end=end,
        total=len(content),
        next_offset=end if end < len(content) else None,
        revision=(
            int(payload["revision"])
            if isinstance(payload.get("revision"), int)
            else None
        ),
        media_type=f"application/vnd.galaris.{route.kind}+json",
        etag=str(payload["etag"]) if route.kind == "contact" and payload.get("etag") else None,
    )


async def galaris_skill_file_bytes(
    ctx: ResourceContext,
    reference: ResourceUri,
) -> bytes:
    """Return authorized skill-file bytes for bounded server-side transfers."""

    from . import skill_provider
    return await skill_provider.file_bytes(ctx, reference)
def _excerpt(payload: dict[str, Any], query: str) -> str:
    text = _json(payload)
    position = text.casefold().find(query.casefold())
    if position < 0:
        return text[:360]
    start = max(0, position - 120)
    return text[start : position + len(query) + 240]


async def galaris_resource_search(
    ctx: ResourceContext,
    reference: ResourceUri,
    query: str,
    *,
    mode: Literal["name", "text", "semantic"],
    max_results: int,
    cursor: str | None,
) -> ResourceSearchResult:
    if reference.segments[:1] == ("skill",):
        from . import skill_provider
        return await skill_provider.search(ctx, reference, query, mode=mode, max_results=max_results, cursor=cursor)
    if reference.segments[:1] == ("documentation",):
        from app.services import require_documentation_access
        await require_documentation_access(ctx.agent_id)
        raise NotImplementedError("Use documentation_search for the versioned Galaris documentation corpus.")
    if mode == "semantic":
        raise NotImplementedError("galaris:// does not expose semantic search.")
    route = _route(reference)
    if not route.is_collection:
        raise ResourceUriError(
            f"Search galaris://{route.kind}/ for matching resources. "
            "Use file_read with the exact URI to inspect one resource."
        )
    offset = max(0, int(cursor or "0"))
    limit = max(1, min(max_results, 500))
    if route.kind is None:
        kinds: tuple[GalarisResourceKind, ...] = tuple(
            kind for kind in _KINDS if kind != "skill"
        )
    else:
        kinds = (route.kind,)
    if ctx.browser_navigation:
        kinds = tuple(kind for kind in kinds if kind != "goal_cycle")
    payloads: list[tuple[GalarisResourceKind, dict[str, Any]]] = []
    for kind in kinds:
        remaining = limit + 1 - len(payloads)
        if remaining <= 0:
            break
        items = await _list_payloads(
            ctx,
            kind,
            query=query,
            offset=offset if len(kinds) == 1 else 0,
            limit=remaining,
            goal_id=route.goal_cycles_for if kind == "goal_cycle" else None,
        )
        payloads.extend((kind, item) for item in items)
    selected = payloads[:limit]
    truncated = len(payloads) > limit
    return ResourceSearchResult(
        uri=str(reference),
        query=query,
        mode=mode,
        hits=[
            ResourceSearchHit(
                resource=(_goal_browser_entry(payload) if ctx.browser_navigation else _goal_folder(payload))
                    if kind == "goal" and (ctx.browser_navigation or route.kind == "goal") else _descriptor(kind, payload),
                excerpt=_excerpt(payload, query),
            )
            for kind, payload in selected
        ],
        truncated=truncated,
        next_cursor=str(offset + limit) if truncated and len(kinds) == 1 else None,
    )


async def galaris_resource_create(
    ctx: ResourceContext,
    reference: ResourceUri,
    content: bytes,
) -> ResourceMutation:
    from . import skill_provider
    return await skill_provider.mutate(ctx, reference, content, operation="create")
async def galaris_resource_write(
    ctx: ResourceContext,
    reference: ResourceUri,
    content: bytes,
    *,
    expected_revision: int | None = None,
    expected_etag: str | None = None,
) -> ResourceMutation:
    if reference.segments[:1] == ("contact",):
        from app.memory import MemoryConflictError, MemoryNotFoundError

        route = _route(reference)
        if route.is_collection or not isinstance(route.identifier, UUID):
            raise ResourceUriError("Contact writes require one exact galaris://contact/<uuid> URI.")
        if _contact_writer is None:
            raise PermissionError("Contact editing is unavailable.")
        try:
            payload = await _contact_writer(route.identifier, ctx.agent_id, content, expected_etag)
        except MemoryNotFoundError as exc:
            raise FileNotFoundError(str(reference)) from exc
        except MemoryConflictError as exc:
            raise ResourceRevisionConflict(str(exc)) from exc
        return ResourceMutation(uri=str(reference), operation="write", state="written",
                                size=len(_json(payload).encode("utf-8")), name=str(payload["display_name"]))
    from . import skill_provider
    return await skill_provider.mutate(ctx, reference, content, operation="write", expected_revision=expected_revision)
async def galaris_resource_append(
    ctx: ResourceContext,
    reference: ResourceUri,
    content: str,
) -> ResourceMutation:
    from . import skill_provider
    return await skill_provider.mutate(ctx, reference, content.encode("utf-8"), operation="append")
async def galaris_resource_delete(
    ctx: ResourceContext,
    reference: ResourceUri,
) -> ResourceMutation:
    from . import skill_provider
    return await skill_provider.mutate(ctx, reference, operation="delete")
async def galaris_resource_move(
    ctx: ResourceContext,
    source: ResourceUri,
    destination: ResourceUri,
    *,
    overwrite: bool,
) -> ResourceMutation:
    from . import skill_provider
    return await skill_provider.move(ctx, source, destination, overwrite=overwrite)
__all__ = [
    "galaris_resource_append",
    "galaris_resource_create",
    "galaris_resource_delete",
    "galaris_resource_info",
    "galaris_resource_list",
    "galaris_resource_move",
    "galaris_resource_read",
    "galaris_resource_search",
    "galaris_resource_write",
    "galaris_skill_file_bytes",
]
