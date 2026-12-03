"""Mount the Galaris MCP catalog and preserve its execution evidence."""

from __future__ import annotations

import asyncio
from collections.abc import AsyncGenerator, Awaitable, Callable, Collection
from contextlib import asynccontextmanager
from dataclasses import dataclass, field
from functools import partial
from typing import Any, cast
from uuid import UUID

import anyio
from anyio.lowlevel import RunVar
from fastmcp import Client, FastMCP
from fastmcp.client.client import CallToolResult
from mcp.shared.exceptions import MCPError
from mcp.types import CallToolResult as WireToolResult
from mcp.types import CONNECTION_CLOSED, TextContent
from mcp.types import Tool as McpTool
from pydantic import JsonValue, TypeAdapter
from core import settings

from app.agent.contracts import ToolEffectPolicy
from app.llm.facade import EmbeddedTaskInference
from app.services.contracts import (
    EXECUTION_META_KEY, McpDispatchClaim, TOOL_ARGUMENTS_META_KEY, current_tool_execution, mcp_declares_read_only,
)
from app.services.agent_registry import (
    AgentToolAdvertisement,
    build_agent_tool_advertisement,
)


_task_mount_slots = RunVar[anyio.CapacityLimiter]("galaris_task_mcp_mount_slots")
_conversation_mount_slots = RunVar[anyio.CapacityLimiter]("galaris_conversation_mcp_mount_slots")
_JSON = TypeAdapter(JsonValue)


def textual_mcp_result(raw: CallToolResult) -> JsonValue:
    """Keep MCP's structured data and unwrap its envelope for textual JSON."""
    if not all(isinstance(part, TextContent) for part in raw.content):
        raise RuntimeError("The native tool did not return a textual receipt.")
    text = "\n".join(part.text for part in raw.content if isinstance(part, TextContent))
    if raw.structured_content is not None and raw.structured_content != {"result": text}:
        return _JSON.validate_python(raw.structured_content)
    try:
        return _JSON.validate_json(text)
    except ValueError:
        return text


def task_mcp_dispatch_claim(origin: EmbeddedTaskInference) -> McpDispatchClaim:
    from app.services.facade import claim_task_mcp_dispatch

    return partial(claim_task_mcp_dispatch, origin.agent_id, origin.task_id, origin.authorize_tool_dispatch)


@asynccontextmanager
async def _mount_session(limiter: RunVar[anyio.CapacityLimiter], limit: int) -> AsyncGenerator[None, None]:
    """Admit a local catalog read before opening its SQL transaction."""
    from core.database import get_db, get_db_session

    try:
        caller = get_db()
    except RuntimeError:
        caller = None
    if caller is not None and caller.in_transaction():
        # A transactional caller may need its uncommitted configuration. Do
        # not queue it while it holds a connection or commit on its behalf.
        yield
        return

    slots = limiter.get(None)
    if slots is None:
        slots = anyio.CapacityLimiter(limit)
        limiter.set(slots)
    async with slots, get_db_session():
        yield


class ExecutionEvidenceClient(Client[Any]):
    """Keep MCP's native content mapping while observing its execution receipts."""

    def __init__(self, server: Any, *, allow_stdio_approval: bool = False) -> None:
        super().__init__(server, init_timeout=5, timeout=300)
        self._mounted_server: FastMCP | None = server if isinstance(server, FastMCP) else None
        self._allow_stdio_approval = allow_stdio_approval

    def tracks_dispatch(self, name: str) -> bool:
        from app.services.facade import MountedAgentMcp

        server = self._mounted_server
        return isinstance(server, MountedAgentMcp) and server.tracks_dispatch(name)

    def bind_external_read_guard(self, guard: Callable[[], Awaitable[None]]) -> None:
        from app.services.facade import MountedAgentMcp

        if not isinstance(self._mounted_server, MountedAgentMcp):
            raise RuntimeError("The live MCP mount cannot authorize external reads.")
        self._mounted_server.external_read_guard = guard

    def has_declared_local_conversation_catalogue(self) -> bool:
        from app.services.facade import MountedAgentMcp

        server = self._mounted_server
        return isinstance(server, MountedAgentMcp) and server.declared_local_conversation_catalogue is True

    def has_declared_production_chat_ask(self) -> bool:
        from app.services.facade import MountedAgentMcp

        server = self._mounted_server
        return isinstance(server, MountedAgentMcp) and server.declared_chat_http_read is not None

    async def conversation_catalog(
        self, *, allow_external_reads: bool, allow_enabled_stdio: bool = False,
        production_chat_ask: bool = False, restoring: bool = False,
    ) -> "MountedMcpTools | None":
        from app.services.facade import MountedAgentMcp

        server = self._mounted_server
        if not isinstance(server, MountedAgentMcp):
            return None
        policies = await server.native_effect_policies()
        async with self:
            mounted = {item.name: item for item in await self.list_tools()}
        external = {name: tool for name, tool in mounted.items() if name not in policies}
        if production_chat_ask:
            bindings = await server.production_chat_ask_bindings(external, restoring=restoring)
            if bindings is None:
                return None
        else:
            bindings = await server.external_read_bindings(
                external, allow_enabled_stdio=allow_enabled_stdio, allow_stdio_approval=self._allow_stdio_approval,
            ) if allow_external_reads else {}
        if external.keys() != bindings.keys():
            return None
        return MountedMcpTools(self, mounted, {name: policies.get(name, "read") for name in mounted},
                               frozenset(mounted.keys() & policies.keys()), bindings)

    async def current_chat_ask_binding(self, name: str, schema: dict[str, Any], binding: str) -> bool:
        from app.services.facade import MountedAgentMcp

        server = self._mounted_server
        return isinstance(server, MountedAgentMcp) and await server.current_chat_ask_binding(name, schema, binding)

    async def production_chat_ask_receipt(self, name: str, arguments: dict[str, JsonValue], schema: dict[str, Any],
                                          binding: str, round_id: UUID, operation: UUID, request: UUID) -> CallToolResult | None:
        from app.services.facade import MountedAgentMcp
        from core.util import get_encryption_service

        server = self._mounted_server
        if not isinstance(server, MountedAgentMcp):
            return None
        encrypted = await server.production_chat_ask_receipt(name, arguments, schema, binding, round_id, operation, request)
        if encrypted is None:
            return None
        try:
            document = _JSON.validate_json(get_encryption_service().decrypt(encrypted))
            if not isinstance(document, dict) or document.get("is_error") is not False:
                return None
            wire = WireToolResult.model_validate({"content":document["content"],
                                                  "structuredContent":document.get("structured_content"), "isError":False})
            return CallToolResult(content=wire.content, structured_content=wire.structured_content,
                                  meta=None, is_error=False)
        except (ValueError, KeyError, TypeError):
            return None

    async def replay_arguments(
        self, name: str, arguments: dict[str, Any], *, schema: dict[str, Any],
    ) -> dict[str, Any]:
        from app.services.facade import mcp_replay_arguments

        if self._mounted_server is None:
            return arguments
        return await mcp_replay_arguments(self._mounted_server, name, arguments, schema)

    async def call_tool(
        self, name: str, arguments: dict[str, Any] | None = None, **kwargs: Any
    ) -> Any:
        from app.services.facade import AUTHORIZATION_META_KEY, AuthorizationRequired, AuthorizationClosed

        execution = current_tool_execution()
        if execution is not None:
            kwargs["meta"] = {
                **(kwargs.get("meta") or {}),
                EXECUTION_META_KEY: {"operation_id": str(execution.operation_id),
                                     **({"durable_receipt": True} if execution.durable_mcp_receipt else {}),
                                     **({"track_dispatch": True} if execution.track_mcp_dispatch else {}),
                                     **({"require_read_only": True} if execution.require_read_only else {}),
                                     **({"enabled_native_read": True} if execution.enabled_native_read else {}),
                                     **({"conversation_effect_fence": True} if execution.conversation_effect_fence else {}),
                                     **({"reconciliation_read": True} if execution.reconciliation_read else {}),
                                     **({"external_read_binding": execution.external_read_binding}
                                        if execution.external_read_binding else {}),
                                     **({"external_read_replay": True} if execution.external_read_replay else {})},
                **({AUTHORIZATION_META_KEY: {"continuation": execution.authorization_continuation}}
                   if execution.authorization_continuation else {}),
            }
        kwargs["raise_on_error"] = False
        try:
            result = cast(Any, await super().call_tool(name, arguments, **kwargs))
        except MCPError as exc:
            if exc.error.code != CONNECTION_CLOSED:
                raise
            # A closed transport does not establish a business failure.
            # Keep the call pending so recovery can resolve possible effects.
            raise asyncio.CancelledError("MCP transport closed during tool execution") from exc
        except (anyio.ClosedResourceError, anyio.BrokenResourceError) as exc:
            raise asyncio.CancelledError("MCP transport closed during tool execution") from exc
        raw_meta: object = result.meta
        if isinstance(raw_meta, dict) and TOOL_ARGUMENTS_META_KEY in cast(dict[str, Any], raw_meta):
            # Model-facing consumers may prefer the structured result to text.
            # Preserve structured fields even when the provider's text is only a summary.
            # Multimodal results already use the content blocks, including the warning.
            if result.structured_content is not None and all(
                isinstance(part, TextContent) for part in result.content
            ):
                result.structured_content = {
                    "result": result.structured_content,
                    "argument_warning": cast(dict[str, Any], raw_meta)[TOOL_ARGUMENTS_META_KEY],
                }
        if isinstance(raw_meta, dict):
            control = cast(dict[str, Any], raw_meta).get(AUTHORIZATION_META_KEY)
            if isinstance(control, dict):
                authorization_control = cast(dict[str, Any], control)
                identifier = UUID(str(authorization_control["request_id"]))
                if execution is not None:
                    execution.outcome = "rejected"
                if authorization_control.get("disposition") == "authorization_required":
                    continuation = authorization_control.get("continuation")
                    raise AuthorizationRequired(identifier, continuation if isinstance(continuation, str) else None)
                raise AuthorizationClosed(identifier, str(authorization_control.get("status") or "invalidated"))
        if execution is not None and isinstance(raw_meta, dict):
            raw_evidence: Any = cast(dict[str, Any], raw_meta).get(EXECUTION_META_KEY)
            evidence = cast(dict[str, Any], raw_evidence) if isinstance(raw_evidence, dict) else {}
            if (evidence and not result.is_error
                and evidence.get("operation_id") == str(execution.operation_id)
                and evidence.get("tool_name") == name
                and evidence.get("wait_for_children") is True):
                execution.wait_for_children = True
            if (
                evidence.get("operation_id")
                == str(execution.operation_id)
                and evidence.get("tool_name") == name
                and evidence.get("outcome") == "rejected"
            ):
                execution.outcome = "rejected"
                execution.permission_rejected = evidence.get("permission_rejected") is True
                execution.arguments_rejected = evidence.get("arguments_rejected") is True
                rejection = evidence.get("scope_rejection")
                if rejection in {"clarify", "deny"}:
                    execution.scope_rejection = rejection
        if result.is_error and result.structured_content is not None:
            # Some servers supply only a structured code (or {}) and put the
            # actionable cause in text blocks.
            # Preserve both rather than hiding the diagnostic behind sparse JSON.
            error_text = "\n".join(part.text for part in result.content if isinstance(part, TextContent))
            if error_text:
                result.structured_content = {"error": error_text, "details": result.structured_content}
        return result


async def mount_native_conversation_tool(
    agent_id: int, name: str, *, resources: dict[str, Any],
) -> ExecutionEvidenceClient:
    """Mount an exact native conversation tool with the usual MCP authorization metadata."""
    from app.services import mcp_loader

    async with _mount_session(_conversation_mount_slots, settings.AGENT_MCP_CONVERSATION_MOUNT_CONCURRENCY):
        server = await mcp_loader.build_agent_mcp(
            agent_id, resources=resources, conversation_only=True,
            allowed_tool_names={name}, include_external=False,
        )
    return ExecutionEvidenceClient(server)


@dataclass(frozen=True)
class MountedMcpTools:
    client: ExecutionEvidenceClient
    definitions: dict[str, McpTool]
    effects: dict[str, ToolEffectPolicy]
    native_names: frozenset[str]
    external_reads: dict[str, str] = field(default_factory=dict[str, str])

    async def replay_arguments(self, name: str, arguments: dict[str, Any]) -> dict[str, Any]:
        tool = self.definitions.get(name)
        return await self.client.replay_arguments(name, arguments, schema=tool.input_schema) if tool is not None else arguments


async def build_mounted_mcp_client(
    agent_id: int, *, task_id: UUID | None = None, resources: dict[str, Any] | None = None,
    include_effects: bool = False,
    include_external: bool | None = None,
    conversation_only: bool | None = None,
    allowed_tool_names: Collection[str] | None = None,
    excluded_tool_names: Collection[str] = (),
    external_reads: bool = False,
    external_tool_names: Collection[str] | None = None,
) -> MountedMcpTools:
    """Freeze the tool definitions exposed to an embedded run."""
    from app.services import mcp_loader

    policies: dict[str, ToolEffectPolicy] = {tool.name: tool.effect_policy for tool in mcp_loader.load_mcp_tools()}
    allowed_native = {name for name, policy in policies.items()
                      if name not in excluded_tool_names and (include_effects or policy == "read")
                      and (allowed_tool_names is None or name in allowed_tool_names)}
    definitions: dict[str, McpTool] = {}

    async def mounted_names() -> frozenset[str]:
        return frozenset(definitions)

    conversation_only = task_id is None if conversation_only is None else conversation_only
    slots = _conversation_mount_slots if conversation_only else _task_mount_slots
    limit = settings.AGENT_MCP_CONVERSATION_MOUNT_CONCURRENCY if conversation_only else settings.AGENT_MCP_MOUNT_CONCURRENCY
    async with _mount_session(slots, limit):
        server = await mcp_loader.build_agent_mcp(
            agent_id, task_id=task_id, conversation_only=conversation_only,
            resources={**(resources or {}), "run_tool_names": mounted_names},
            allowed_tool_names=allowed_native,
            include_external=external_reads or (include_effects if include_external is None else include_external),
            external_tool_names=external_tool_names, allow_stdio=not external_reads,
        )
        client = ExecutionEvidenceClient(server)
        async with client:
            definitions.update((tool.name, tool) for tool in await client.list_tools()
                               if tool.name not in excluded_tool_names)
    native_names = frozenset(definitions.keys() & allowed_native)
    bindings = {}
    if external_reads:
        qualified = {name: tool for name, tool in definitions.items() if name not in native_names}
        bindings = await server.external_read_bindings(qualified)
        definitions = {name: tool for name, tool in definitions.items() if name in native_names or name in bindings}
    effects: dict[str, ToolEffectPolicy] = {}
    for name, tool in definitions.items():
        effects[name] = policies.get(name, "read" if mcp_declares_read_only(tool.annotations) else "non_idempotent")
    return MountedMcpTools(client, definitions, effects, native_names, bindings)


async def build_conversation_client(
    agent_id: int,
    *,
    resources: dict[str, Any],
    allowed_tool_names: Collection[str] | None = None,
) -> tuple[ExecutionEvidenceClient, AgentToolAdvertisement]:
    """Build the shared round MCP client without constructing an SDK toolset."""

    from app.conversation.contracts import ConversationTurn
    from app.services import mcp_loader

    turn = resources.get("conversation_turn")
    allow_stdio_approval = isinstance(turn, ConversationTurn) and (
        turn.origin == "voice"
        or (turn.origin == "text" and not turn.force_response and turn.messaging_context.get("platform") == "internal")
    )
    async with _mount_session(_conversation_mount_slots, settings.AGENT_MCP_CONVERSATION_MOUNT_CONCURRENCY):
        server = await mcp_loader.build_agent_mcp(
            agent_id, runtime="internal", task_id=None, resources=resources,
            conversation_only=True, allowed_tool_names=allowed_tool_names, include_task_context=True,
            allow_stdio_approval=allow_stdio_approval,
        )
        names = server.initial_conversation_names
        advertisement = await build_agent_tool_advertisement(
            agent_id, runtime="internal", conversation_only=True, include_task_only_tools=True,
            mounted_native_tool_names=names if names is not None else await server.native_tool_names(),
            mounted_task_context=server.initial_task_context,
        )
    return ExecutionEvidenceClient(server, allow_stdio_approval=allow_stdio_approval), advertisement


def sdk_conversation_toolset(agent_id: int, client: ExecutionEvidenceClient) -> Any:
    """Compatibility entry point used only after choosing the historical loop."""
    from .mcp_legacy import conversation_toolset

    return conversation_toolset(agent_id, client)


async def build_conversation_toolset(
    agent_id: int, *, resources: dict[str, Any], allowed_tool_names: Collection[str] | None = None,
) -> tuple[Any, AgentToolAdvertisement]:
    client, advertisement = await build_conversation_client(
        agent_id, resources=resources, allowed_tool_names=allowed_tool_names,
    )
    return sdk_conversation_toolset(agent_id, client), advertisement


async def mount_task_mcp_server(
    agent_id: int,
    *,
    task_id: UUID | None = None,
    resources: dict[str, Any] | None = None,
) -> FastMCP:
    """Mount a Task catalog without tying discovery to a model SDK."""
    from app.services import mcp_loader

    async with _mount_session(_task_mount_slots, settings.AGENT_MCP_MOUNT_CONCURRENCY):
        return await mcp_loader.build_agent_mcp(
            agent_id,
            runtime="internal",
            task_id=task_id,
            resources=resources,
        )


async def build_agent_mcp_toolset(
    agent_id: int,
    *,
    task_id: UUID | None = None,
    eager_tool_names: set[str] | None = None,
    expected_catalog_version: str | None = None,
    resources: dict[str, Any] | None = None,
) -> Any:
    """Compatibility entry point for the historical Task executor."""
    from .mcp_legacy import build_agent_mcp_toolset as build_legacy_toolset

    return await build_legacy_toolset(
        agent_id, task_id=task_id, eager_tool_names=eager_tool_names,
        expected_catalog_version=expected_catalog_version, resources=resources,
    )
