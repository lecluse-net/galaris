"""MCP tools use the same commands and task numbers as the web interface."""

from datetime import date
from typing import Annotated, Any, Literal, TypedDict
from uuid import UUID, uuid4

from fastapi.encoders import jsonable_encoder
from pydantic import Field, with_config

from app.services import McpToolContext, mcp_tool
from app.services.contracts import ToolArgumentsRejectedError, current_tool_execution
from app.share.contracts import GrantUpdate as Grant

from .facade import project_request

Positive = Annotated[int, Field(gt=0)]
Title = Annotated[str, Field(min_length=1, max_length=400)]
Html = Annotated[str, Field(max_length=2_000_000)]
Priority = Literal["LOW", "NORMAL", "HIGH"]
Status = Annotated[str, Field(min_length=1, max_length=60)]
Relation = Literal[
    "RELATED",
    "DUPLICATES",
    "DUPLICATED_BY",
    "BLOCKS",
    "BLOCKED_BY",
    "PRECEDES",
    "FOLLOWS",
    "COPIED_TO",
    "COPIED_FROM",
]


@with_config(extra="forbid")
class Changes(TypedDict, total=False):
    """Keep omitted fields distinct from explicit nulls in the approval fingerprint."""

    project_id: Positive
    title: Title
    description: Html
    priority: Priority
    start_date: date | None
    due_date: date | None
    tracker_id: Positive
    category_id: Positive | None


def _editor_target(ctx: McpToolContext, arguments: dict[str, Any]) -> None:
    if not ctx.conversation_only:
        return
    task_id = getattr(ctx.resource("conversation_turn"), "project_task_id", None)
    if ctx.editor_tool_surface != "project" or not task_id or arguments.get("id", arguments.get("parent_id")) != task_id:
        raise ToolArgumentsRejectedError("Only the displayed task or a new child of that task can be edited here.")


async def _call(ctx: McpToolContext, action: str, **fields: Any) -> dict[str, Any]:
    payload = {
        k: v
        for k, v in fields.items()
        if v is not None
        or (k == "parent_id" and action in {"move", "preview"})
        or (action == "edit" and k in {"start_date", "due_date", "category_id"})
    }
    if action not in {"list", "get", "catalog", "preview", "configure"}:
        execution = current_tool_execution()
        payload.setdefault("event_id", execution.operation_id if execution is not None else uuid4())
    return await project_request(ctx.agent_id, action, jsonable_encoder(payload))


@mcp_tool(
    "project",
    approval="enabled",
    effect_policy="read",
    concurrency_policy="safe",
    conversation_policy="short",
    approval_reason="Read current task data under its live ACL.",
)
async def project_list(
    ctx: McpToolContext,
    search: str | None = None,
    project_id: Positive | None = None,
    parent_id: Annotated[int, Field(ge=0)] | None = None,
    mine: bool = False,
    open: bool = False,
    owner_user_id: Positive | None = None,
    owner_agent_id: Positive | None = None,
    priority: Priority | None = None,
    status: Status | None = None,
    tracker_id: Positive | None = None,
    category_id: Positive | None = None,
    topic_id: UUID | None = None,
    due_before: date | None = None,
    page: Positive = 1,
    page_size: Annotated[int, Field(ge=1, le=500)] = 50,
) -> dict[str, Any]:
    """Find authorized project tasks across branches, or use mine and open to see your pending tasks."""
    return await _call(
        ctx,
        "list",
        search=search,
        project_id=project_id,
        parent_id=parent_id,
        mine=mine,
        open=open,
        owner_user_id=owner_user_id,
        owner_agent_id=owner_agent_id,
        priority=priority,
        status=status,
        tracker_id=tracker_id,
        category_id=category_id,
        topic_id=topic_id,
        due_before=due_before,
        page=page,
        page_size=page_size,
    )


@mcp_tool(
    "project",
    approval="enabled",
    effect_policy="read",
    concurrency_policy="safe",
    conversation_policy="short",
    approval_reason="Read current task data under its live ACL.",
)
async def project_get(
    ctx: McpToolContext,
    id: Positive,
) -> dict[str, Any]:
    """Read a project task by number, including its current version, history, discussion, files and time."""
    return await _call(ctx, "get", id=id)


@mcp_tool(
    "project",
    approval="enabled",
    effect_policy="read",
    concurrency_policy="safe",
    conversation_policy="short",
    approval_reason="Read current task data under its live ACL.",
)
async def project_catalog(
    ctx: McpToolContext,
) -> dict[str, Any]:
    """List task statuses, trackers, categories and available principals."""
    return await _call(ctx, "catalog")


@mcp_tool(
    "project",
    approval="enabled",
    effect_policy="read",
    concurrency_policy="safe",
    conversation_policy="short",
    approval_reason="Read current task data under its live ACL.",
)
async def project_preview(
    ctx: McpToolContext,
    id: Positive,
    parent_id: Positive | None,
) -> dict[str, Any]:
    """Preview how moving a branch changes inherited access. Use null to preview a root."""
    return await _call(ctx, "preview", id=id, parent_id=parent_id)


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="short",
    validate_arguments=_editor_target,
    approval_reason="Change shared project data.",
)
async def project_create(
    ctx: McpToolContext,
    title: Title,
    project_id: Positive | None = None,
    parent_id: Positive | None = None,
    owner_user_id: Positive | None = None,
    owner_agent_id: Positive | None = None,
    description: Html = "",
    priority: Priority = "NORMAL",
    tracker_id: Positive | None = None,
    category_id: Positive | None = None,
    start_date: date | None = None,
    due_date: date | None = None,
    event_id: UUID | None = None,
) -> dict[str, Any]:
    """Create a project task. Provide title and project_id. A subtask inherits its parent project if project_id is omitted. Omit the owner to assign yourself. Description is editorial HTML."""
    return await _call(
        ctx,
        "create",
        title=title,
        project_id=project_id,
        parent_id=parent_id,
        owner_user_id=owner_user_id,
        owner_agent_id=owner_agent_id,
        description=description,
        priority=priority,
        tracker_id=tracker_id,
        category_id=category_id,
        start_date=start_date,
        due_date=due_date,
        event_id=event_id,
    )


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="short",
    validate_arguments=_editor_target,
    approval_reason="Change shared project data.",
)
async def project_edit(
    ctx: McpToolContext,
    id: Positive,
    expected_lock_version: Positive,
    fields: Changes,
    event_id: UUID | None = None,
) -> dict[str, Any]:
    """Edit task fields at the current version. Description is editorial HTML. Use null to remove optional dates or category."""
    return await _call(
        ctx,
        "edit",
        id=id,
        expected_lock_version=expected_lock_version,
        **fields,
        event_id=event_id,
    )


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="short",
    validate_arguments=_editor_target,
    approval_reason="Change shared project data.",
)
async def project_transition(
    ctx: McpToolContext,
    id: Positive,
    expected_lock_version: Positive,
    status: Status,
    progress: Annotated[int, Field(ge=0, le=100)] | None = None,
    event_id: UUID | None = None,
) -> dict[str, Any]:
    """Change a leaf status and progress. Only its owner can close a completed leaf."""
    return await _call(
        ctx,
        "transition",
        id=id,
        expected_lock_version=expected_lock_version,
        status=status,
        progress=progress,
        event_id=event_id,
    )


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="forbidden",
    approval_reason="Change shared project data.",
)
async def project_move(
    ctx: McpToolContext,
    id: Positive,
    expected_lock_version: Positive,
    parent_id: Positive | None,
    event_id: UUID | None = None,
    preview_token: str | None = None,
) -> dict[str, Any]:
    """Pass the preview_token from project_preview to guard against changed access. Use null for a root."""
    return await _call(
        ctx,
        "move",
        id=id,
        expected_lock_version=expected_lock_version,
        parent_id=parent_id,
        event_id=event_id,
        preview_token=preview_token,
    )


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="forbidden",
    approval_reason="Change shared project data.",
)
async def project_transfer(
    ctx: McpToolContext,
    id: Positive,
    expected_lock_version: Positive,
    owner_user_id: Positive | None = None,
    owner_agent_id: Positive | None = None,
    event_id: UUID | None = None,
) -> dict[str, Any]:
    """Transfer ownership to one user or agent."""
    return await _call(
        ctx,
        "transfer",
        id=id,
        expected_lock_version=expected_lock_version,
        owner_user_id=owner_user_id,
        owner_agent_id=owner_agent_id,
        event_id=event_id,
    )


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="forbidden",
    approval_reason="Change shared project data.",
)
async def project_share(
    ctx: McpToolContext,
    id: Positive,
    expected_lock_version: Positive,
    level: Literal["private", "groups", "public"],
    grants: list[Grant],
    can_write: bool = False,
    event_id: UUID | None = None,
) -> dict[str, Any]:
    """Replace direct grants and access level. Inherited access remains live."""
    return await _call(
        ctx,
        "share",
        id=id,
        expected_lock_version=expected_lock_version,
        level=level,
        grants=grants,
        can_write=can_write,
        event_id=event_id,
    )


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="short",
    validate_arguments=_editor_target,
    approval_reason="Change shared project data.",
)
async def project_comment(
    ctx: McpToolContext,
    id: Positive,
    expected_lock_version: Positive,
    content: Html,
    resource_uris: list[str] | None = None,
    event_id: UUID | None = None,
) -> dict[str, Any]:
    """Post an editorial HTML comment and optional File Share URIs."""
    return await _call(
        ctx,
        "comment",
        id=id,
        expected_lock_version=expected_lock_version,
        content=content,
        resource_uris=resource_uris,
        event_id=event_id,
    )


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="short",
    validate_arguments=_editor_target,
    approval_reason="Change shared project data.",
)
async def project_attach(
    ctx: McpToolContext,
    id: Positive,
    expected_lock_version: Positive,
    resource_uri: str,
    event_id: UUID | None = None,
) -> dict[str, Any]:
    """Attach a File Share URI to the task description. Source rights apply."""
    return await _call(
        ctx,
        "attach",
        id=id,
        expected_lock_version=expected_lock_version,
        resource_uri=resource_uri,
        event_id=event_id,
    )


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="short",
    validate_arguments=_editor_target,
    approval_reason="Change shared project data.",
)
async def project_time(
    ctx: McpToolContext,
    id: Positive,
    expected_lock_version: Positive,
    spent_on: date,
    duration_minutes: Positive,
    comment: str | None = None,
    event_id: UUID | None = None,
) -> dict[str, Any]:
    """Record time spent in minutes with the date and optional comment."""
    return await _call(
        ctx,
        "time",
        id=id,
        expected_lock_version=expected_lock_version,
        spent_on=spent_on,
        duration_minutes=duration_minutes,
        comment=comment,
        event_id=event_id,
    )


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="forbidden",
    approval_reason="Change shared project data.",
)
async def project_archive(
    ctx: McpToolContext,
    id: Positive,
    expected_lock_version: Positive,
    archived: bool,
    event_id: UUID | None = None,
) -> dict[str, Any]:
    """Archive or restore a task and recalculate its ancestors."""
    return await _call(
        ctx,
        "archive",
        id=id,
        expected_lock_version=expected_lock_version,
        archived=archived,
        event_id=event_id,
    )


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="short",
    validate_arguments=_editor_target,
    approval_reason="Change shared project data.",
)
async def project_link(
    ctx: McpToolContext,
    id: Positive,
    expected_lock_version: Positive,
    target_id: Positive,
    relation_type: Relation = "RELATED",
    event_id: UUID | None = None,
) -> dict[str, Any]:
    """Add one reciprocal relation to another authorized task."""
    return await _call(
        ctx,
        "link",
        id=id,
        expected_lock_version=expected_lock_version,
        target_id=target_id,
        relation_type=relation_type,
        event_id=event_id,
    )


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="short",
    validate_arguments=_editor_target,
    approval_reason="Change shared project data.",
)
async def project_unlink(
    ctx: McpToolContext,
    id: Positive,
    expected_lock_version: Positive,
    target_id: Positive,
    relation_type: Relation,
    event_id: UUID | None = None,
) -> dict[str, Any]:
    """Remove a task relation using its current direction."""
    return await _call(
        ctx,
        "unlink",
        id=id,
        expected_lock_version=expected_lock_version,
        target_id=target_id,
        relation_type=relation_type,
        event_id=event_id,
    )


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="short",
    validate_arguments=_editor_target,
    approval_reason="Change shared project data.",
)
async def project_topic(
    ctx: McpToolContext,
    id: Positive,
    expected_lock_version: Positive,
    topic_id: UUID,
    event_id: UUID | None = None,
) -> dict[str, Any]:
    """Associate an authorized Topic with this task."""
    return await _call(
        ctx,
        "topic",
        id=id,
        expected_lock_version=expected_lock_version,
        topic_id=topic_id,
        event_id=event_id,
    )


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="short",
    validate_arguments=_editor_target,
    approval_reason="Change shared project data.",
)
async def project_untopic(
    ctx: McpToolContext,
    id: Positive,
    expected_lock_version: Positive,
    topic_id: UUID,
    event_id: UUID | None = None,
) -> dict[str, Any]:
    """Remove a Topic association."""
    return await _call(
        ctx,
        "untopic",
        id=id,
        expected_lock_version=expected_lock_version,
        topic_id=topic_id,
        event_id=event_id,
    )


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="short",
    validate_arguments=_editor_target,
    approval_reason="Change shared project data.",
)
async def project_work(
    ctx: McpToolContext,
    id: Positive,
    expected_lock_version: Positive,
    work_id: UUID,
    event_id: UUID | None = None,
) -> dict[str, Any]:
    """Attach a visible Work to this task. Its outcome cannot close the task."""
    return await _call(
        ctx,
        "work",
        id=id,
        expected_lock_version=expected_lock_version,
        work_id=work_id,
        event_id=event_id,
    )


@mcp_tool(
    "project",
    approval="ask",
    conversation_policy="forbidden",
    approval_reason="Change shared project data.",
)
async def project_configure(
    ctx: McpToolContext,
    catalog: Literal["statuses", "trackers", "categories"],
    code: Annotated[str, Field(min_length=1, max_length=60)],
    label: Annotated[str, Field(min_length=1, max_length=150)],
    position: int,
    archived: bool = False,
) -> dict[str, Any]:
    """Create, rename, reorder or archive a shared catalogue value with configuration permission."""
    return await _call(
        ctx,
        "configure",
        catalog=catalog,
        code=code,
        label=label,
        position=position,
        archived=archived,
    )
