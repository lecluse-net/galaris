"""Lease-bound MCP dispatch and recovery for the native Task loop."""

import json
from dataclasses import dataclass
from functools import partial
from typing import Literal, cast
from uuid import UUID, uuid4

from fastmcp.client.client import CallToolResult
from pydantic import BaseModel, ConfigDict, Field, JsonValue, TypeAdapter

from app.agent import HarnessCheckpointError, parse_scope
from app.agent.contracts import AgentRunRequest, LegacyTaskCatalogue, ToolEffectPolicy
from app.llm.facade import EmbeddedTaskInference
from app.services import list_enabled_native_mcp_definitions
from app.services.contracts import ToolExecutionContext, ToolPermissionRejectedError, tool_execution
from app.services.facade import (
    AuthorizationClosed, AuthorizationRequired, authorization_status, can_reuse_native_read, can_reuse_native_task_get,
    finish_action,
    read_committed_task_authorization, read_committed_task_dispatch, record_recovered_file_creation,
    recover_authorized_task_file_creation, task_mcp_dispatch_status,
)
from core.database import get_db_session, release_db_transaction
from core.native_runtime import NativeProcess

from .browser_port import task_browser_port
from .mcp_toolset import MountedMcpTools, build_mounted_mcp_client, task_mcp_dispatch_claim, textual_mcp_result
from .rust_effect_wire import ToolEffectExchange
from .rust_task_admission import is_exact_local_mount, task_catalogue
from .task_tool_scope import recover_task_mcp_outcome, task_receipts_are_current, task_tool_scope
from .tool_results import native_document_creation_path, reported_tool_failure


_MAX_TOOL_RESULT_BYTES = 2 * 1024 * 1024
_JSON = TypeAdapter(JsonValue)
_LIVE_EFFECT = frozenset({"executing", "completed", "outcome_unknown", "failed"})
PROCESS_LAUNCH_TOOL = "process_start"
PREPARED_BROWSER_TOOLS = frozenset({"browser_navigate", "browser_scroll"})
_DYNAMIC_PROCESS_TOOLS = frozenset({PROCESS_LAUNCH_TOOL, "process_analyze_run"})


class TaskToolCall(BaseModel):
    model_config = ConfigDict(extra="forbid", frozen=True)

    call_id: str = Field(min_length=1, max_length=128)
    name: str = Field(min_length=1, max_length=200)
    arguments: dict[str, JsonValue]


class TaskToolReceipt(BaseModel):
    operation_id: UUID
    call: TaskToolCall
    content: str | None = None
    authorized: bool = False
    policy: ToolEffectPolicy = "read"
    waiting: bool = False
    authorization_id: UUID | None = None
    continuation: str | None = None
    wait_for_children: bool = False

    def settle(self, payload: JsonValue, *, success: bool) -> None:
        content = json.dumps(payload, ensure_ascii=False, sort_keys=True)
        if len(content.encode()) > _MAX_TOOL_RESULT_BYTES:
            if self.policy != "read":
                raise HarnessCheckpointError("The Task effect returned an oversized receipt.")
            content = '{"status":"rejected","error":"Read a smaller page."}'
            success = False
        self.content, self.authorized = content, success
        self.waiting = False
        self.continuation = None


async def _before_effect(origin: EmbeddedTaskInference) -> None:
    async with get_db_session():
        try:
            await origin.authorize()
        except PermissionError as exc:
            raise ToolPermissionRejectedError("The current Task lease no longer permits this action.") from exc


async def mount_admitted_task_reads(
    origin: EmbeddedTaskInference, admitted: LegacyTaskCatalogue,
) -> MountedMcpTools:
    """Rebuild only the frozen local definitions and bind live Task authority on dispatch."""
    await release_db_transaction()
    mounted = await build_mounted_mcp_client(
        origin.agent_id, task_id=origin.task_id, allowed_tool_names=admitted.names, include_external=False,
        resources={"before_tool_effect": partial(_before_effect, origin), "claim_mcp_dispatch": task_mcp_dispatch_claim(origin)},
    )
    if (
        not is_exact_local_mount(mounted, admitted.names) or task_catalogue(mounted) != admitted
        or not all(mounted.client.tracks_dispatch(name) for name in admitted.names)
    ):
        raise HarnessCheckpointError("The admitted local Task read catalogue changed or is no longer authorized.")
    return mounted


async def mount_task_effects(
    request: AgentRunRequest, origin: EmbeddedTaskInference, *, bounded_reads: frozenset[str],
    include_unplanned_reads: bool, allow_process_launch: bool, admitted_prepared_tools: frozenset[str],
    allow_external_reads: bool = False, frozen_native_names: frozenset[str] | None = None,
) -> MountedMcpTools | None:
    scope = task_tool_scope(request)
    if scope.delivery_recovery or (scope.eager_names is None and parse_scope(request.data) is None):
        return None
    definitions = await list_enabled_native_mcp_definitions(
        origin.agent_id, runtime="internal", task_id=origin.task_id, allowed_tool_names=scope.eager_names,
    )
    selected = request.data.get("plan_tools")
    process_launch = allow_process_launch and isinstance(selected, list) and PROCESS_LAUNCH_TOOL in selected
    tracked_prepared_tools = (
        frozenset(name for name in admitted_prepared_tools if name in selected)
        if isinstance(selected, list) else frozenset[str]()
    )
    compatible = [
        tool for tool in definitions
        if (tool.authorization_boundary == "native" or tool.name in tracked_prepared_tools)
        and not tool.name.startswith("console_")
        and (tool.name not in _DYNAMIC_PROCESS_TOOLS or (process_launch and tool.name == PROCESS_LAUNCH_TOOL))
        and tool.name not in scope.excluded_names
    ]
    defined_effect_services = {
        tool.service_code for tool in compatible if tool.effect_descriptor is not None and tool.effect_policy != "read"
    }
    supported: dict[str, ToolEffectPolicy] = {
        tool.name: tool.effect_policy for tool in compatible
        if scope.eager_names is not None or (
            tool.effect_descriptor is not None or (
                tool.effect_policy == "read" and (include_unplanned_reads or tool.service_code in defined_effect_services)
            )
        )
    }
    if frozen_native_names is not None:
        # A newly admitted native tool belongs to a fresh run, not to an
        # existing provider transcript. Lost permissions still remove tools.
        supported = {name: policy for name, policy in supported.items() if name in frozen_native_names}
    # A direct Task can discover the current external catalogue. Planned
    # Tasks still probe only explicitly selected names. The mounted server
    # requires read annotations and binds each offered tool to a live HTTP/SSE
    # connection and schema. Older runs without bindings do not rediscover.
    external_names = (scope.eager_names - scope.excluded_names - {tool.name for tool in definitions}
                      if scope.eager_names is not None else None)
    external_reads = allow_external_reads and (bool(external_names)
                                              or (include_unplanned_reads and external_names is None))

    def needs_mount(policies: dict[str, ToolEffectPolicy]) -> bool:
        # A selected or admission-scoped read needs the real catalogue when
        # the narrow standalone routes cannot advertise it.
        return (any(policy != "read" for policy in policies.values()) or (
            (scope.eager_names is not None or include_unplanned_reads) and not policies.keys() <= bounded_reads
        ))

    if not external_reads and not needs_mount(supported):
        return None
    await release_db_transaction()
    mounted = await build_mounted_mcp_client(
        origin.agent_id, task_id=origin.task_id, include_effects=True, include_external=False,
        allowed_tool_names=supported,
        external_reads=external_reads, external_tool_names=external_names,
        resources={
            "before_tool_effect": partial(_before_effect, origin),
            "claim_mcp_dispatch": task_mcp_dispatch_claim(origin),
            "tracked_prepared_tools": tracked_prepared_tools,
        },
    )
    if ((not mounted.external_reads and not needs_mount(mounted.effects))
            or not all(mounted.client.tracks_dispatch(name) for name in mounted.definitions)):
        return None
    if mounted.external_reads:
        mounted.client.bind_external_read_guard(partial(_before_effect, origin))
    return mounted


@dataclass(frozen=True)
class _Invocation:
    payload: JsonValue
    success: bool
    wait_for_children: bool
    rejected: bool


async def _call_tool(
    origin: EmbeddedTaskInference, catalog: MountedMcpTools, receipt: TaskToolReceipt, *, verify_read: bool = False,
) -> _Invocation:
    await origin.authorize()
    await release_db_transaction()
    call = receipt.call
    binding = catalog.external_reads.get(call.name)
    arguments = call.arguments
    if call.name in PREPARED_BROWSER_TOOLS:
        if arguments.get("output", "content") != "content":
            return _Invocation({"isError": True, "error": "Use content output for this Task browser action."},
                               False, False, True)
        arguments = {**arguments, "output": "content"}
    execution = ToolExecutionContext(
        uuid4() if verify_read else receipt.operation_id, call.name,
        authorization_continuation=None if verify_read else receipt.continuation,
        require_read_only=receipt.policy == "read", enabled_native_read=verify_read,
        track_mcp_dispatch=not verify_read, durable_mcp_receipt=not verify_read,
        external_read_binding=binding, external_read_replay=verify_read and binding is not None,
    )
    async with catalog.client:
        with tool_execution(execution):
            tool_result = cast(CallToolResult, await catalog.client.call_tool(call.name, arguments))
    payload = textual_mcp_result(tool_result)
    ok = not tool_result.is_error and reported_tool_failure(payload) is None
    return _Invocation(payload, ok, execution.wait_for_children, execution.outcome == "rejected")


async def _invoke(
    origin: EmbeddedTaskInference, catalog: MountedMcpTools, receipt: TaskToolReceipt, *, verify_read: bool = False,
) -> tuple[JsonValue, bool, bool]:
    result = await _call_tool(origin, catalog, receipt, verify_read=verify_read)
    if not result.success and receipt.policy != "read" and not result.rejected:
        raise HarnessCheckpointError("The Task tool's effect needs reconciliation.")
    return result.payload, result.success, result.wait_for_children


async def _verify_saved_read(
    origin: EmbeddedTaskInference, catalog: MountedMcpTools, receipt: TaskToolReceipt,
) -> None:
    payload, success, _ = await _invoke(origin, catalog, receipt, verify_read=True)
    if not success or json.dumps(payload, ensure_ascii=False, sort_keys=True) != receipt.content:
        raise HarnessCheckpointError("The saved Task read no longer matches an authorized live read.")
    await release_db_transaction()


async def _reauthorize_saved_plan_read(origin: EmbeddedTaskInference, receipt: TaskToolReceipt) -> None:
    """Release only the original, acknowledged local read under current rights."""
    call = receipt.call
    payload = _JSON.validate_json(receipt.content) if receipt.content is not None else None
    await origin.authorize(model_loop=True)
    if call.name == "task_get":
        authorized = (
            isinstance(payload, dict) and isinstance(task_id := payload.get("id"), str)
            and isinstance(uri := payload.get("resource_uri"), str)
            and await can_reuse_native_task_get(
                origin.agent_id, origin.task_id, receipt.operation_id, call.arguments, saved_id=task_id, saved_uri=uri,
            )
        )
    else:
        authorized = payload is not None and await can_reuse_native_read(
            origin.agent_id, origin.task_id, call.name, call.arguments, receipt.operation_id, plan_receipt=payload,
        )
    if not authorized:
        raise HarnessCheckpointError("The saved PLAN Task read is no longer authorized.")
    await origin.authorize_tool_dispatch()
    await release_db_transaction()


async def _verify_saved_effect(origin: EmbeddedTaskInference, receipt: TaskToolReceipt) -> None:
    assert receipt.content is not None
    payload = _JSON.validate_json(receipt.content)
    if receipt.call.name == PROCESS_LAUNCH_TOOL:
        observed = payload.get("run_id") if isinstance(payload, dict) else None
        if not isinstance(observed, str):
            raise HarnessCheckpointError("The saved Process receipt has no run identity.")
        try:
            observed_run = UUID(observed)
        except ValueError as exc:
            raise HarnessCheckpointError("The saved Process receipt has an invalid run identity.") from exc
        await _process_receipt(origin, receipt, observed_run=observed_run)
        return
    uri = payload.get("uri") if isinstance(payload, dict) else None
    documents = {uri} if isinstance(uri, str) and uri.startswith(("document://", "data://")) else set[str]()
    if not await task_receipts_are_current(origin.agent_id, origin.task_id, {receipt.call.name}, documents):
        raise HarnessCheckpointError("The Task no longer has access to a recorded effect.")
    await release_db_transaction()
    if receipt.call.name in PREPARED_BROWSER_TOOLS and isinstance(payload, str):
        # A browser content receipt belongs to a Task-owned sidecar session.
        # A generic acknowledgement contains no such content to replay.
        try:
            header = _JSON.validate_json(payload.partition("\n\n")[0])
        except ValueError as exc:
            raise HarnessCheckpointError("The saved Task browser receipt is no longer available.") from exc
        session = receipt.call.arguments.get("session_id")
        if (not isinstance(header, dict) or not isinstance(session, str) or header.get("session_id") != session
                or type(revision := header.get("revision")) is not int
                or not await task_browser_port().matches_receipt(origin.agent_id, origin.task_id, session, revision)):
            raise HarnessCheckpointError("The saved Task browser receipt is no longer available.")
        await release_db_transaction()


async def _verify_saved_receipt(
    origin: EmbeddedTaskInference, catalog: MountedMcpTools, receipt: TaskToolReceipt,
) -> None:
    if not receipt.authorized or receipt.content is None:
        return
    if receipt.policy == "read":
        await _verify_saved_read(origin, catalog, receipt)
    else:
        await _verify_saved_effect(origin, receipt)


async def _recover_dispatched_read(
    origin: EmbeddedTaskInference, catalog: MountedMcpTools, receipt: TaskToolReceipt,
) -> None:
    payload, success, _ = await _invoke(origin, catalog, receipt, verify_read=True)
    receipt.settle(payload, success=success)


async def _process_receipt(
    origin: EmbeddedTaskInference, receipt: TaskToolReceipt, *, observed_run: UUID | None = None,
) -> JsonValue:
    from app.process.facade import task_launch_receipt

    workflow = receipt.call.arguments.get("workflow_id")
    result = None
    await release_db_transaction()
    async with get_db_session():
        await origin.authorize()
        if isinstance(workflow, str) and await task_receipts_are_current(
            origin.agent_id, origin.task_id, {PROCESS_LAUNCH_TOOL}, set(),
        ):
            result = await task_launch_receipt(
                origin.agent_id, origin.task_id, receipt.operation_id, workflow,
                wait_for_completion=receipt.call.arguments.get("wait_for_completion") is True,
                observed_run=observed_run,
            )
    if result is None:
        raise HarnessCheckpointError("The original Task Process launch could not be confirmed.")
    return _JSON.validate_python(result.model_dump(mode="json"))


async def _recover_dispatched_effect(origin: EmbeddedTaskInference, receipt: TaskToolReceipt) -> None:
    call = receipt.call
    if call.name == PROCESS_LAUNCH_TOOL:
        data = await _process_receipt(origin, receipt)
        # A deferred Process permit belongs to its worker. Task observation is
        # not authorization to settle or dispatch the external effect.
        receipt.settle(data, success=True)
        return
    if call.name == "file_create" and native_document_creation_path(call.arguments):
        async with get_db_session():
            await origin.authorize()
            resource = await recover_authorized_task_file_creation(
                origin.agent_id, "internal", origin.task_id, receipt.operation_id,
            )
        if resource is not None:
            data = resource.model_dump(mode="json", exclude_none=True)
            await record_recovered_file_creation(origin.agent_id, origin.task_id, data)
            await finish_action(receipt.authorization_id, receipt=data)
            receipt.settle(cast(JsonValue, data), success=True)
            return
        # A generic acknowledgement cannot replace the original Document identity.
        raise HarnessCheckpointError("The original Task Document creation was not confirmed.")
    recovered = await recover_task_mcp_outcome(
        origin.agent_id, origin.task_id, call.name, receipt.operation_id, call.arguments, authorize=origin.authorize,
    )
    if recovered is None:
        raise HarnessCheckpointError("The Task tool's outcome is unknown. Its dispatch was not repeated.")
    await finish_action(receipt.authorization_id, receipt=recovered)
    receipt.settle(cast(JsonValue, recovered), success=True)


type _Disposition = Literal["receipt", "authorization", "children"]


async def _settle_legacy(
    origin: EmbeddedTaskInference, catalog: MountedMcpTools, receipt: TaskToolReceipt, *, replay: bool,
) -> _Disposition:
    if receipt.content is not None:
        await _verify_saved_receipt(origin, catalog, receipt)
        return "children" if receipt.wait_for_children else "receipt"
    if replay:
        status = await task_mcp_dispatch_status(origin.agent_id, origin.task_id, receipt.call.name, receipt.operation_id)
        await release_db_transaction()
        if status != "unclaimed":
            if receipt.policy == "read":
                await _recover_dispatched_read(origin, catalog, receipt)
            else:
                await _recover_dispatched_effect(origin, receipt)
            return "receipt"
    if receipt.waiting:
        assert receipt.authorization_id is not None
        decision = await authorization_status(receipt.authorization_id, agent_id=origin.agent_id)
        if decision == "pending":
            return "authorization"
        if decision in _LIVE_EFFECT:
            raise HarnessCheckpointError("The authorized Task tool's earlier outcome is unknown.")
        if decision != "approved":
            receipt.settle({"status": "rejected", "authorization_status": decision}, success=False)
            return "receipt"
    try:
        payload, success, receipt.wait_for_children = await _invoke(origin, catalog, receipt)
    except AuthorizationRequired as exc:
        receipt.authorization_id = exc.request_id
        receipt.continuation = exc.continuation
        receipt.waiting = True
        return "authorization"
    except AuthorizationClosed as exc:
        if exc.status in _LIVE_EFFECT:
            raise HarnessCheckpointError("The authorized Task tool's earlier outcome is unknown.") from exc
        receipt.settle({"status": "rejected", "authorization_status": exc.status}, success=False)
        return "receipt"
    receipt.settle(payload, success=success)
    return "children" if receipt.wait_for_children else "receipt"


async def _settle_native(
    origin: EmbeddedTaskInference, catalog: MountedMcpTools, receipt: TaskToolReceipt, process: NativeProcess,
    *, exact_saved_reads: bool = False, reuse_plan_reads: bool = False,
) -> _Disposition:
    call = receipt.call
    exchange = ToolEffectExchange(process, "task", call.call_id, receipt.operation_id)
    await exchange.send(
        "open", settled=receipt.content is not None, authorized=receipt.authorized, waiting=receipt.waiting,
        authorization_id=str(receipt.authorization_id) if receipt.authorization_id is not None else None,
        wait_for_children=receipt.wait_for_children,
    )
    invocation: _Invocation | None = None
    pending: AuthorizationRequired | None = None
    while True:
        frame = await exchange.next()
        if frame["kind"] == "task-tool-observe":
            await origin.authorize()
            await release_db_transaction()
            if frame["fact"] == "dispatch":
                state = await read_committed_task_dispatch(origin.agent_id, origin.task_id, call.name, receipt.operation_id)
            elif frame["fact"] == "authorization" and receipt.authorization_id is not None:
                state = await read_committed_task_authorization(origin.agent_id, origin.task_id, receipt.authorization_id)
            else:
                raise HarnessCheckpointError("The Rust Task requested an invalid evidence lookup.")
            await exchange.send("fact", state=state)
            continue
        action = frame["action"]
        if action == "invoke":
            outcome: dict[str, object] = {}
            try:
                invocation = await _call_tool(origin, catalog, receipt)
                outcome.update(outcome="ready", success=invocation.success, rejected=invocation.rejected,
                               wait_for_children=invocation.wait_for_children)
            except AuthorizationRequired as exc:
                pending = exc
                outcome["outcome"] = "approval_required"
            except AuthorizationClosed as exc:
                outcome.update(outcome="approval_closed", status=exc.status)
            await exchange.send("outcome", **outcome)
            continue
        if action == "verify_read":
            if exact_saved_reads and await read_committed_task_dispatch(
                origin.agent_id, origin.task_id, call.name, receipt.operation_id,
            ) != "acknowledged":
                raise HarnessCheckpointError("The original Task read receipt could not be verified.")
            if reuse_plan_reads:
                await _reauthorize_saved_plan_read(origin, receipt)
            else:
                await _verify_saved_read(origin, catalog, receipt)
        elif action == "verify_effect":
            await _verify_saved_effect(origin, receipt)
        elif action == "recover_read":
            if exact_saved_reads:
                raise HarnessCheckpointError("The original Task read result was not saved and cannot be replaced.")
            await _recover_dispatched_read(origin, catalog, receipt)
        elif action == "recover_effect":
            await _recover_dispatched_effect(origin, receipt)
        elif action == "wait":
            if pending is not None:
                receipt.authorization_id, receipt.continuation, receipt.waiting = pending.request_id, pending.continuation, True
        elif action == "reject":
            receipt.settle({"status": "rejected", "authorization_status": str(frame["status"])}, success=False)
        elif action == "settle" and invocation is not None:
            receipt.wait_for_children = invocation.wait_for_children
            receipt.settle(invocation.payload, success=invocation.success)
        elif action != "reuse":
            raise HarnessCheckpointError("The Rust Task returned an invalid tool settlement.")
        if frame["completion"] == "authorization" and receipt.waiting:
            return "authorization"
        if frame["completion"] == "children" and receipt.content is not None:
            return "children"
        if frame["completion"] == "receipt" and receipt.content is not None:
            return "receipt"
        raise HarnessCheckpointError("The Rust Task did not settle its tool operation.")


async def settle_task_tool(
    origin: EmbeddedTaskInference, catalog: MountedMcpTools, receipt: TaskToolReceipt, *, replay: bool,
    process: NativeProcess | None = None, exact_saved_reads: bool = False, reuse_plan_reads: bool = False,
) -> _Disposition:
    if process is not None:
        return await _settle_native(
            origin, catalog, receipt, process,
            exact_saved_reads=exact_saved_reads or reuse_plan_reads, reuse_plan_reads=reuse_plan_reads,
        )
    if exact_saved_reads or reuse_plan_reads:
        raise HarnessCheckpointError("The admitted local Task reads require native receipt control.")
    return await _settle_legacy(origin, catalog, receipt, replay=replay)
