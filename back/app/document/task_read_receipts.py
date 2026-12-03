"""Reauthorize saved document results without dispatching tools or reading the live text."""

from collections.abc import Mapping
from uuid import UUID

from pydantic import BaseModel, ConfigDict, JsonValue
from sqlalchemy import select

from app.agent import Agent, sharing_owner_teams
from app.services import McpToolContext
from core.database import get_db, release_db_transaction, run_postgres_command
from core.native_runtime import RuntimeFeature, runtime_binary
from core.team import TeamModel
from core.user import UserModel

from . import item_sharing, resource_service
from .data.access import accessible_clause
from .data.models import Dataset, DatasetRevision
from .dataset_port import dataset_compatibility
from .models import Document, DocumentRevision
from .tool_access import require_document_tool_scope


class _TextRevisionAccess(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)

    authorized: bool


async def authorize_text_revision_receipt(
    agent_id: int, document_id: UUID, revision: int, content_sha256: str,
    *, document_page: dict[str, JsonValue] | None = None,
) -> bool:
    """Verify the saved full digest or compare a page against its archived revision."""
    feature = (RuntimeFeature.LEGACY_DOCUMENT_TASK_READ_COMPLETION if document_page is None
               else RuntimeFeature.LEGACY_DOCUMENT_TASK_READ_PAGE_COMPLETION)
    binary = runtime_binary(feature)
    if binary is None:
        return False
    await release_db_transaction()
    response = await run_postgres_command(binary, "document-read-receipt", {
        "agent_id": agent_id, "document_id": str(document_id),
        "revision": revision, "content_sha256": content_sha256,
        **({"document_page": document_page} if document_page is not None else {}),
    }, timeout=15)
    return _TextRevisionAccess.model_validate_json(response).authorized


def _identity(arguments: Mapping[str, JsonValue]) -> UUID | None:
    selector = arguments.get("document_id")
    if not isinstance(selector, str):
        return None
    try:
        return UUID(selector.strip().removeprefix("document://"))
    except ValueError:
        return None


def _number(value: JsonValue) -> int | None:
    return value if type(value) is int and value > 0 else None


async def _document(identity: UUID, ctx: McpToolContext) -> Document | None:
    try:
        await require_document_tool_scope(ctx.agent_id, identity)
        item = await resource_service.item_record(identity, revisions=False, contents=False)
        if item is None or item.node_kind != "document":
            return None
        await resource_service.assert_item_access(item, ctx.agent_id)
        return item
    except (PermissionError, resource_service.DocumentPermissionError, resource_service.DocumentNotFoundError):
        return None


async def chart(_ctx: McpToolContext, _arguments: Mapping[str, JsonValue], saved: JsonValue) -> bool:
    # This transformation is determined only by the original supplied values.
    return isinstance(saved, dict) and isinstance(saved.get("html"), str)


async def revision_list(ctx: McpToolContext, arguments: Mapping[str, JsonValue], saved: JsonValue) -> bool:
    identity = _identity(arguments)
    if identity is None or not isinstance(saved, dict) or saved.get("uri") != f"document://{identity}":
        return False
    items = saved.get("items")
    if not isinstance(items, list) or len(items) > 50:
        return False
    numbers: set[int] = set()
    for row in items:
        if not isinstance(row, dict) or (number := _number(row.get("revision"))) is None:
            return False
        numbers.add(number)
    item = await _document(identity, ctx)
    if item is None:
        return False
    adapter = dataset_compatibility()
    if item.document_format == "dataset" and adapter is not None and await adapter.contains(identity):
        if await get_db().scalar(select(Dataset.id).where(Dataset.id == identity, accessible_clause(ctx.agent_id))) is None:
            return False
        query = select(DatasetRevision.revision).where(
            DatasetRevision.dataset_id == identity, DatasetRevision.revision.in_(numbers),
        )
    else:
        query = select(DocumentRevision.revision).where(
            DocumentRevision.document_id == identity, DocumentRevision.revision.in_(numbers),
        )
    return not numbers or set(await get_db().scalars(query)) == numbers


async def revision_compare(ctx: McpToolContext, arguments: Mapping[str, JsonValue], saved: JsonValue) -> bool:
    identity = _identity(arguments)
    before = _number(arguments.get("before_revision"))
    after = _number(arguments.get("after_revision"))
    if (
        identity is None or before is None or after is None or not isinstance(saved, dict)
        or saved.get("uri") != f"document://{identity}"
        or saved.get("before_revision") != before or saved.get("after_revision") != after
        or await _document(identity, ctx) is None
    ):
        return False
    numbers = {before, after}
    return set(await get_db().scalars(select(DocumentRevision.revision).where(
        DocumentRevision.document_id == identity, DocumentRevision.revision.in_(numbers),
    ))) == numbers


async def sharing(ctx: McpToolContext, arguments: Mapping[str, JsonValue], saved: JsonValue) -> bool:
    identity = _identity(arguments)
    if identity is None or not isinstance(saved, dict) or (version := _number(saved.get("lock_version"))) is None:
        return False
    try:
        item = await item_sharing.require_agent_sharing_target(identity, agent_id=ctx.agent_id, enforce_tool_scope=True)
    except (PermissionError, resource_service.DocumentPermissionError, resource_service.DocumentNotFoundError):
        return False
    # Grants use a version fence, but the selectable principal directory can
    # also shrink independently when an account or team is deactivated.
    if item.lock_version != version:
        return False
    principals: dict[str, set[int]] = {"agent": set(), "team": set(), "user": set()}
    for key in ("options", "grants", "owner_groups"):
        entries = saved.get(key)
        if not isinstance(entries, list) or len(entries) > 8192:
            return False
        for entry in entries:
            if not isinstance(entry, dict) or not _remember_principal(principals, entry):
                return False
    owner = saved.get("owner")
    if owner is not None and (not isinstance(owner, dict) or not _remember_principal(principals, owner)):
        return False
    groups = saved["owner_groups"]
    assert isinstance(groups, list)
    if groups and not {
        _number(entry.get("id")) for entry in groups if isinstance(entry, dict)
    } <= set(await get_db().scalars(sharing_owner_teams(item.owner_agent_id, item.owner_user_id))):
        return False
    for kind, query, column in (
        ("agent", select(Agent.id).where(Agent.deleted_at.is_(None)), Agent.id),
        ("team", select(TeamModel.id).where(TeamModel.deleted_at.is_(None)), TeamModel.id),
        ("user", select(UserModel.id).where(UserModel.is_active.is_(True)), UserModel.id),
    ):
        ids = principals[kind]
        if ids and set(await get_db().scalars(query.where(column.in_(ids)))) != ids:
            return False
    return True


def _remember_principal(principals: dict[str, set[int]], entry: Mapping[str, JsonValue]) -> bool:
    kind, identity = entry.get("kind"), _number(entry.get("id"))
    if not isinstance(kind, str) or kind not in principals or identity is None:
        return False
    principals[kind].add(identity)
    return True
