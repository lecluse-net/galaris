"""Execution evidence shared by native tools and their runtime adapters."""

from __future__ import annotations

from collections.abc import Awaitable, Callable
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import dataclass
from functools import lru_cache
import json
from pathlib import Path
from typing import Generator, Literal, cast
from uuid import UUID

from mcp.types import ToolAnnotations

from .mcp_presentation import (
    MAX_PRESENTATIONS as MAX_PRESENTATIONS,
    MCP_PRESENTATIONS_KEY as MCP_PRESENTATIONS_KEY,
    McpPresentation as McpPresentation,
    McpTable as McpTable,
    read_presentations as read_presentations,
)

EXECUTION_META_KEY = "galaris.execution/v1"
TOOL_ARGUMENTS_META_KEY = "galaris.tool-arguments/v1"
type McpDispatchClaim = Callable[[str, UUID], Awaitable[None]]
EditorToolSurface = Literal["document", "process"]

FileIndexingMode = Literal["excluded", "known_uris", "recursive"]
FILE_INDEXING_PARAM = "services.fileindexing"
MANAGEMENT_SCOPE_PARAM = "services.management_scope"
CHAT_CHANNEL_PARAM = "chat.channel_enabled"
VOICE_AUTO_ANSWER_PARAM = "voice.auto_answer"


@lru_cache
def builtin_file_indexing_modes(service: str) -> tuple[FileIndexingMode, ...]:
    """Portable modes shared by built-in bridges and the native DbAdmin reconciler."""
    manifest = Path(__file__).with_name("file_indexing_modes.json")
    modes = cast(dict[str, list[FileIndexingMode]], json.loads(manifest.read_text(encoding="utf-8")))
    return tuple(modes[service])


PERSONAL_MANAGEMENT_SCOPES = ("personal", "team", "all")
OPTIONAL_MANAGEMENT_SCOPES = ("usage", *PERSONAL_MANAGEMENT_SCOPES)
MANAGEMENT_SCOPE_OPTIONS = {
    "agent": ("usage", "team", "all"),
    "calendar": PERSONAL_MANAGEMENT_SCOPES,
    "contact": PERSONAL_MANAGEMENT_SCOPES,
    "document": PERSONAL_MANAGEMENT_SCOPES,
    "goal": OPTIONAL_MANAGEMENT_SCOPES,
    "process": OPTIONAL_MANAGEMENT_SCOPES,
    "service": OPTIONAL_MANAGEMENT_SCOPES,
    "skills": OPTIONAL_MANAGEMENT_SCOPES,
    "task": PERSONAL_MANAGEMENT_SCOPES,
}


def default_management_scope(service_code: str) -> str:
    """Software defaults for active connections without a local scope override."""
    options = MANAGEMENT_SCOPE_OPTIONS.get(service_code, ())
    return "personal" if "personal" in options and service_code != "service" else "usage"


def mcp_declares_read_only(annotations: ToolAnnotations | None) -> bool:
    return annotations is not None and annotations.read_only_hint is True and annotations.destructive_hint is not True


@dataclass
class ToolExecutionContext:
    operation_id: UUID
    tool_name: str
    outcome: Literal["unknown", "rejected", "returned"] = "unknown"
    entered: bool = False
    authorization_continuation: str | None = None
    authorization_context: str | None = None
    scope_rejection: Literal["clarify", "deny"] | None = None
    wait_for_children: bool = False
    permission_rejected: bool = False
    arguments_rejected: bool = False
    reconciliation_read: bool = False
    durable_mcp_receipt: bool = False
    track_mcp_dispatch: bool = False
    require_read_only: bool = False
    enabled_native_read: bool = False
    conversation_effect_fence: bool = False
    external_read_binding: str | None = None
    external_read_replay: bool = False


_execution: ContextVar[ToolExecutionContext | None] = ContextVar("tool_execution", default=None)


def current_tool_execution() -> ToolExecutionContext | None:
    return _execution.get()


@contextmanager
def tool_execution(context: ToolExecutionContext) -> Generator[ToolExecutionContext]:
    token = _execution.set(context)
    try:
        yield context
    finally:
        _execution.reset(token)


class ToolCallRejectedError(ValueError):
    """An explicit precondition rejected a call before any external effect."""


class ToolArgumentsRejectedError(ToolCallRejectedError):
    """The same arguments cannot pass validation in this run."""


class ToolPermissionRejectedError(ToolCallRejectedError):
    """Call-time authorization rejected a mounted tool before any effect."""


class ScopePreflightRejected(ToolCallRejectedError):
    """A server-owned scope decision, distinct from correctable argument errors."""

    def __init__(self, decision: Literal["clarify", "deny"], reason: str) -> None:
        super().__init__(reason)
        self.decision: Literal["clarify", "deny"] = decision
