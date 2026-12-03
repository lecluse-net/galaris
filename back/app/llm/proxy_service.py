"""Experimental OpenAI-compatible proxy."""

from __future__ import annotations

import asyncio
import json
from collections.abc import AsyncGenerator, Awaitable, Callable
from contextlib import aclosing
from dataclasses import dataclass
from datetime import datetime, timezone
from typing import Annotated, Any, AsyncIterator, Literal, Optional
from uuid import UUID

import httpx
import anyio
from fastapi.responses import JSONResponse, StreamingResponse
from loguru import logger
from pydantic import BaseModel, Field, TypeAdapter, ValidationError
from starlette.types import Receive, Scope, Send
from .provider_errors import ProviderHTTPError

from app.agent.contracts import ChildWaitRequested
from core.database import get_db_session
from core.i18n import render_prompt, t, tr
from . import llm_call_service, llm_provider_service, llm_service, model_usages
from core.util import as_dict, as_list
from .call_capture import text_call_capture
from .embedded_runtime import EmbeddedRequestLimitExceeded
from .models import LLMCall
from .profile_route import provider_reports_overload
from .provider_models import LLM
from .correlation import current_deep_session
from .provider_facade import (
    ChatStreamAdapter,
    ProviderAuthenticationError,
    ProviderUnavailableError,
    ReasoningEffort,
    ResponsesOperation,
    chat_transport_for,
    openai_protocol_base_url,
    responses_transport_for,
    adapt_request_parameters,
    request_parameter_policy_for,
    supports_native_responses_upstream,
)
from .resource_discovery import provider_connection
from .generation_capacity import apply_generation_capacity
from .call_deadline import LLMCallDeadline, LLMCallTimeoutError
from .image_trace import compact_trace_images
from .responses_stream import complete_function_argument_deltas
from .responses_trace import (
    ResponsesStreamTrace,
    request_messages as responses_request_messages,
    response_trace as responses_response_trace,
)
from .reasoning import (
    effective_reasoning_effort,
    normalize_reasoning_effort,
)
from .trace import StreamTrace, response_trace
from .subscription_policy import enforce_subscription_access
from .stream_updates import StreamUpdates


PROXY_TIMEOUT = httpx.Timeout(connect=10.0, read=600.0, write=60.0, pool=10.0)
_EMPTY_EMBEDDED_ANSWER = "The provider ended the turn without an answer or a tool call."
_STREAM_ERROR_STATUSES = {"rate_limit_error": 429, "timeout_error": 504, "overloaded_error": 529}
_PRIVATE_PROVIDER_ERROR = "The provider could not complete the request with private input."
_INPUT_ECHO_FIELDS = frozenset({"input", "instructions", "messages", "prompt", "request", "request_body"})


class NativeChatStreamError(RuntimeError):
    """The native text stream did not produce a valid completion."""


class OwnedResponsesStream(StreamingResponse):
    """Own the Responses transport even before the first body read."""

    def __init__(
        self, relay: AsyncGenerator[bytes, None], *, headers: dict[str, str],
        abandon: Callable[[], Awaitable[None]],
    ) -> None:
        self._opened = False
        self._closed = False
        self._relay = relay
        self._abandon = abandon
        self._body = self._iterate()
        super().__init__(self._body, media_type="text/event-stream", headers=headers)

    async def _iterate(self) -> AsyncGenerator[bytes, None]:
        self._opened = True
        async with aclosing(self._relay) as relay:
            async for chunk in relay:
                yield chunk

    async def aclose(self) -> None:
        if self._closed:
            return
        self._closed = True
        with anyio.CancelScope(shield=True):
            await self._body.aclose()
            if not self._opened:
                # Closing an unstarted async generator never enters its finally block.
                await self._abandon()

    async def __call__(self, scope: Scope, receive: Receive, send: Send) -> None:
        try:
            await super().__call__(scope, receive, send)
        finally:
            await self.aclose()


class _NativeChatChunk(BaseModel):
    kind: Literal["chunk"]
    payload: dict[str, Any]
    text: str | None


class _NativeChatDone(BaseModel):
    kind: Literal["done"]


class _NativeChatFailure(BaseModel):
    kind: Literal["failure"]
    message: str


_NATIVE_CHAT_FRAME = TypeAdapter(Annotated[
    _NativeChatChunk | _NativeChatDone | _NativeChatFailure, Field(discriminator="kind"),
])


def _native_text_delta(payload: dict[str, Any], *, finish_reason: str | None) -> str | None:
    """Compatibility parser for a development image still running v4."""
    raw_choices = payload.get("choices")
    choices = as_list(raw_choices)
    has_usage = isinstance(payload.get("usage"), dict)
    if raw_choices == [] and has_usage:
        return None
    if len(choices) != 1:
        raise NativeChatStreamError("Expected one text choice before the end of the native chat stream.")
    choice = as_dict(choices[0])
    delta = as_dict(choice.get("delta"))
    content = delta.get("content")
    if (choice.get("index") != 0 or not isinstance(choice.get("delta"), dict)
            or delta.get("tool_calls") or delta.get("function_call")
            or (content is not None and not isinstance(content, str))):
        raise NativeChatStreamError("The native chat stream returned a non-text choice.")
    if finish_reason:
        # An accounting frame can repeat the terminal choice, the assistant role
        # and empty content fields without extending the response.
        if (has_usage and choice.get("finish_reason") == finish_reason
                and all(value in (None, "", [], {}) or (key == "role" and value == "assistant")
                        for key, value in delta.items())):
            return None
        raise NativeChatStreamError("The native chat stream changed its terminal choice.")
    return content


def provider_stream_error_status(error: object) -> int | None:
    payload = as_dict(error)
    for key in ("code", "status", "status_code"):
        value = payload.get(key)
        if isinstance(value, str) and len(value) == 3 and value.isascii() and value.isdecimal():
            value = int(value)
        if type(value) is int and 400 <= value <= 599:
            return value
    for key in ("type", "code"):
        category = payload.get(key)
        if isinstance(category, str) and (status := _STREAM_ERROR_STATUSES.get(category)) is not None:
            return status
    return 529 if provider_reports_overload(json.dumps(error, ensure_ascii=False)) else None


def _without_input_echoes(payload: dict[str, Any]) -> dict[str, Any]:
    """Keep the provider result and correlation but never its copy of the input."""
    return {key: value for key, value in payload.items() if key not in _INPUT_ECHO_FIELDS}


def _private_provider_exception(exc: Exception, model_name: str) -> Exception:
    """Retain local control flow and retry classification without provider detail."""
    if isinstance(exc, ProviderHTTPError):
        return ProviderHTTPError(exc.status_code, model_name, _PRIVATE_PROVIDER_ERROR)
    if isinstance(exc, ProviderAuthenticationError):
        return ProviderAuthenticationError(
            _PRIVATE_PROVIDER_ERROR, status_code=exc.status_code, relogin_required=exc.relogin_required,
        )
    if isinstance(exc, EmbeddedRequestLimitExceeded):
        return EmbeddedRequestLimitExceeded(_PRIVATE_PROVIDER_ERROR)
    if isinstance(exc, ChildWaitRequested):
        return ChildWaitRequested(_PRIVATE_PROVIDER_ERROR)
    if isinstance(exc, LLMCallTimeoutError):
        return LLMCallTimeoutError(_PRIVATE_PROVIDER_ERROR)
    if isinstance(exc, httpx.TransportError):
        return httpx.TransportError(_PRIVATE_PROVIDER_ERROR)
    if isinstance(exc, ProviderUnavailableError):
        return ProviderUnavailableError(_PRIVATE_PROVIDER_ERROR)
    if provider_reports_overload(str(exc)):
        return ProviderHTTPError(529, model_name, _PRIVATE_PROVIDER_ERROR)
    if isinstance(exc, NativeChatStreamError):
        return NativeChatStreamError(_PRIVATE_PROVIDER_ERROR)
    return RuntimeError(_PRIVATE_PROVIDER_ERROR)


async def _reject_private_provider_response(
    upstream: httpx.Response, client: httpx.AsyncClient, call_id: UUID, llm: LLM,
) -> JSONResponse:
    """Do not read a provider rejection body that could repeat the physical request."""
    status_code = upstream.status_code
    response_headers = _response_headers(upstream, call_id)
    try:
        await llm_call_service.finalize_call(
            call_id, trace={}, status="error",
            error=f"{_PRIVATE_PROVIDER_ERROR} (HTTP {status_code})",
            input_rate=llm.cost_per_input_token,
            cached_input_rate=llm.cost_per_cached_input_token,
            output_rate=llm.cost_per_output_token,
        )
    finally:
        await upstream.aclose()
        await client.aclose()
    return JSONResponse(
        content={"error": {"message": _PRIVATE_PROVIDER_ERROR}},
        status_code=status_code,
        headers=response_headers,
    )


async def require_managed_runtime_context(managed_runtime_request: bool, task_id: UUID | None) -> None:
    if managed_runtime_request and task_id is None and current_deep_session() is None:
        raise ValueError(await tr("llm_api.errors.managed_runtime_task_required"))


async def _send_best_effort(
    client: httpx.AsyncClient, endpoint: str, headers: dict[str, str],
    body: dict[str, Any], *, stream: bool,
    before_retry: Callable[[httpx.Response, dict[str, Any]], Awaitable[None]] | None = None,
) -> httpx.Response:
    from copy import deepcopy
    from .request_parameters import PAYLOAD_PARAMETERS

    forwarded = deepcopy(body)
    # Preserve functional requirements, including budgets and structured output.
    budgets = {"max_tokens", "max_output_tokens", "max_completion_tokens", "budget_tokens"}
    # A selected serving tier must not silently turn into a different product.
    required = PAYLOAD_PARAMETERS | budgets | {"service_tier"}

    def contains_budget(value: object) -> bool:
        return isinstance(value, dict) and any(
            key in budgets or contains_budget(child) for key, child in as_dict(value).items()
        )

    while True:
        response = await client.send(
            client.build_request("POST", endpoint, headers=headers, json=forwarded), stream=stream,
        )
        if response.status_code not in {400, 422}:
            return response
        await response.aread()
        try:
            error = as_dict(response.json().get("error"))
        except (ValueError, AttributeError):
            return response
        parameter = error.get("param")
        if (error.get("code") not in {"unsupported_parameter", "unsupported_value", "unknown_parameter"}
                or not isinstance(parameter, str)):
            return response
        path = [parameter] if parameter in forwarded else parameter.split(".")
        if (not all(path) or any(part in budgets for part in path)
                or (path[0] in required and path != ["text", "verbosity"])):
            return response
        parent = forwarded
        for part in path[:-1]:
            child = parent.get(part)
            if not isinstance(child, dict):
                return response
            parent = as_dict(child)
        if path[-1] not in parent or contains_budget(parent[path[-1]]):
            return response
        # Only an explicit, pre-generation rejection permits a reduced request.
        # Never retry a rate limit, transport failure or a partially delivered stream.
        # Each retry removes an existing field, so nested negotiation is bounded too.
        del parent[path[-1]]
        await response.aclose()
        if before_retry is not None:
            await before_retry(response, forwarded)


async def _run_stream_cleanup(
    operation: Callable[[], Awaitable[None]],
    *,
    call_id: UUID,
    operation_name: str,
) -> None:
    """Run bounded persistence/transport cleanup outside an HTTP cancel scope."""

    with anyio.CancelScope(shield=True):
        try:
            with anyio.fail_after(10.0):
                await operation()
        except BaseException as exc:
            if isinstance(exc, (KeyboardInterrupt, SystemExit)):
                raise
            logger.opt(exception=exc).error(
                "LLM {} failed for call {}", operation_name, call_id
            )


async def _finish_cancelled_request(
    client: httpx.AsyncClient, call_id: UUID, llm: LLM, *, upstream: httpx.Response | None = None,
) -> None:
    """A cancellation before reading the provider body still owns its transport and call."""
    async def finalize() -> None:
        await llm_call_service.finalize_call(
            call_id, trace={}, status="cancelled", error=(
                "LLM request cancelled before response headers." if upstream is None
                else "LLM request cancelled before reading the response body."
            ),
            input_rate=llm.cost_per_input_token,
            cached_input_rate=llm.cost_per_cached_input_token,
            output_rate=llm.cost_per_output_token,
        )

    async def close() -> None:
        try:
            if upstream is not None:
                await upstream.aclose()
        finally:
            await client.aclose()

    await _run_stream_cleanup(finalize, call_id=call_id, operation_name="request cancellation")
    await _run_stream_cleanup(close, call_id=call_id, operation_name="request cleanup")


def _response_headers(upstream: httpx.Response, call_id: UUID) -> dict[str, str]:
    """Keep retry guidance and correlation without forwarding provider cookies."""
    headers = {"X-Galaris-LLM-Call-Id": str(call_id)}
    for name in ("retry-after", "retry-after-ms", "x-request-id"):
        if value := upstream.headers.get(name):
            headers[name] = value
    return headers


def _upstream_response_succeeded(http_success: bool, payload: dict[str, Any]) -> bool:
    """Reject OpenAI error envelopes even when the provider returns HTTP 200."""
    return http_success and payload.get("error") is None


def _remove_galaris_fields(body: dict[str, Any]) -> None:
    for key in tuple(body):
        if key.startswith("galaris_"):
            body.pop(key, None)


def parse_proxy_model(value: Any) -> int:
    """Parse the legacy ``llm-<id>`` technical alias.

    Existing managed runtimes retain compatibility; new external clients should use ``LLM.code``.
    """
    raw = str(value or "").strip()
    if raw.startswith("llm-"):
        raw = raw[4:]
    try:
        return int(raw)
    except ValueError as exc:
        raise ValueError(t("llm_api.errors.invalid_proxy_model")) from exc


async def resolve_proxy_llm(
    value: Any,
    *,
    agent_id: int | None = None,
) -> LLM:
    """Resolve a proxy model by code, text-tier alias, or legacy identifier."""
    raw = str(value or "").strip()
    if not raw:
        raise ValueError(await tr("llm_api.errors.model_required"))

    llm = await llm_service.get_llm_by_code(raw)
    if llm is not None:
        return llm

    tier = model_usages.text_tier_for_alias(raw)
    if tier is not None:
        llm = await llm_service.get_profile_llm_for_agent_id(tier, agent_id)
        if llm is not None:
            return llm

    # Legacy managed-runtime compatibility for ``llm-17`` and integer identifiers.
    try:
        llm_id = parse_proxy_model(raw)
    except ValueError as exc:
        raise LookupError(
            render_prompt(
                await tr("llm_api.errors.llm_code_not_found"),
                llm_id=raw,
            )
        ) from exc

    llm = await llm_service.get_llm(llm_id)
    if llm is None:
        raise LookupError(
            render_prompt(
                await tr("llm_api.errors.llm_code_not_found"),
                llm_id=raw,
            )
        )
    return llm


async def resolve_task_executor_llm(task_id: UUID | None) -> LLM | None:
    """Return a task-specific high or standard executor override."""
    if task_id is None:
        return None

    from app.task import task_service

    task = await task_service.get_by_id(task_id)
    if task is None:
        return None
    effort = str(task.effort or "standard").strip().lower()
    if effort != "high":
        return None
    return await llm_service.get_executor_llm_for_task(task)


@dataclass(frozen=True, slots=True)
class TaskReasoningPolicy:
    """A task policy distinguishes frozen automatic mode from no task policy."""

    resolved: bool
    effort: ReasoningEffort | None = None


async def resolve_task_reasoning_effort(
    task_id: UUID | None,
    agent_run_id: UUID | None,
) -> TaskReasoningPolicy:
    """Return the effort frozen for a run, with a profile fallback for legacy tasks."""

    if task_id is None:
        return TaskReasoningPolicy(resolved=False)
    from app.task import task_service

    task = await task_service.get_by_id(task_id)
    if task is None:
        return TaskReasoningPolicy(resolved=False)
    task_override = normalize_reasoning_effort(
        getattr(task, "reasoning_effort_override", None)
    )
    if task_override is not None:
        return TaskReasoningPolicy(resolved=True, effort=task_override)
    task_data = as_dict(task.data)
    identity = as_dict(task_data.get("_agent_run_identity"))
    frozen_run_id = str(identity.get("request_run_id") or "")
    if (
        (agent_run_id is None or frozen_run_id == str(agent_run_id))
        and "reasoning_effort" in identity
    ):
        return TaskReasoningPolicy(
            resolved=True,
            effort=normalize_reasoning_effort(identity.get("reasoning_effort")),
        )

    model_field = model_usages.EXECUTOR
    if str(task.effort or "standard").strip().lower() == "high":
        high_llm = await llm_service.get_profile_llm(
            model_usages.EXECUTOR_HIGH,
            agent=task.agent,
        )
        if high_llm is not None:
            model_field = model_usages.EXECUTOR_HIGH
    return TaskReasoningPolicy(
        resolved=True,
        effort=await llm_service.get_profile_reasoning_effort(
            model_field,
            agent=task.agent,
        ),
    )


def _chat_completion_from_stream_trace(
    trace: StreamTrace,
    *,
    model: str,
    response_id: str | None = None,
    created: int | None = None,
) -> dict[str, Any]:
    """Collapse converted Chat Completions chunks into one ordinary completion."""
    trace_data = trace.result()
    metadata = trace.metadata or {}
    raw_tools = as_list(trace_data.get("tool_calls"))
    tool_calls: list[dict[str, Any]] = []
    for index, raw_tool in enumerate(raw_tools):
        tool = as_dict(raw_tool)
        arguments = tool.get("arguments")
        serialized_arguments = (
            arguments
            if isinstance(arguments, str)
            else json.dumps(arguments if arguments is not None else {}, ensure_ascii=False)
        )
        tool_calls.append({
            "id": str(tool.get("id") or f"tool-{index}"),
            "type": str(tool.get("type") or "function"),
            "function": {
                "name": str(tool.get("name") or "unknown"),
                "arguments": serialized_arguments,
            },
        })

    message: dict[str, Any] = {
        "role": "assistant",
        "content": str(trace_data.get("response_text") or "") or None,
    }
    reasoning = str(trace_data.get("reasoning") or "")
    if reasoning:
        message["reasoning_content"] = reasoning
    if tool_calls:
        message["tool_calls"] = tool_calls

    completion: dict[str, Any] = {
        "id": str(trace_data.get("upstream_request_id") or response_id or ""),
        "object": "chat.completion",
        "model": str(metadata.get("model") or model),
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": (
                str(trace_data.get("finish_reason"))
                if trace_data.get("finish_reason")
                else "tool_calls" if tool_calls else "stop"
            ),
        }],
        "usage": as_dict(trace_data.get("usage")),
    }
    effective_created = metadata.get("created", created)
    if isinstance(effective_created, int):
        completion["created"] = effective_created
    for key in ("provider", "service_tier", "system_fingerprint"):
        if metadata.get(key) is not None:
            completion[key] = metadata[key]
    return completion


def _serialized_final_chat_completion(trace: StreamTrace, *, model: str) -> str:
    """Serialize one complete result, or nothing until a terminal chunk exists."""

    if not trace.finish_reason:
        return ""
    return json.dumps(
        _chat_completion_from_stream_trace(trace, model=model),
        ensure_ascii=False,
        separators=(",", ":"),
    )


def _serialized_final_responses_result(trace: ResponsesStreamTrace) -> str:
    """Serialize only the terminal Responses object, never its SSE event envelope."""

    if trace.terminal_response is None:
        return ""
    return json.dumps(
        trace.terminal_response,
        ensure_ascii=False,
        separators=(",", ":"),
    )


async def _consume_adapted_stream_as_completion(
    upstream: httpx.Response,
    *,
    model: str,
    adapter: ChatStreamAdapter,
    deadline: LLMCallDeadline,
) -> tuple[dict[str, Any], str]:
    """Consume an adapted SSE response while preserving a non-streaming contract."""
    trace = StreamTrace()
    async for line in deadline.iterate(upstream.aiter_lines(), completed=lambda: adapter.terminal):
        decoded_event: dict[str, Any] | None = None
        if line.startswith("data:"):
            data = line[5:].strip()
            if data and data != "[DONE]":
                try:
                    decoded = json.loads(data)
                except json.JSONDecodeError:
                    decoded = None
                if isinstance(decoded, dict):
                    decoded_event = as_dict(decoded)
        if adapter.terminal:
            continue
        if decoded_event is None:
            continue
        for payload in adapter.convert(decoded_event):
            trace.add_payload(payload)
    if not adapter.terminal:
        raise RuntimeError("the provider stream ended before its terminal response")
    payload = _chat_completion_from_stream_trace(
        trace,
        model=adapter.model or model,
        response_id=adapter.response_id,
        created=adapter.created,
    )
    return payload, json.dumps(
        payload,
        ensure_ascii=False,
        separators=(",", ":"),
    )


async def proxy_chat_completion(
    body: dict[str, Any],
    *,
    purpose: str | None = None,
    task_id: Optional[UUID],
    task_attempt_id: UUID | None = None,
    agent_run_id: Optional[UUID] = None,
    conversation_round_id: Optional[UUID] = None,
    process_run_id: Optional[UUID] = None,
    agent_id: Optional[int] = None,
    llm_override: LLM | None = None,
    route_executor_model: bool = True,
    unwrap_deferred_tools: bool = False,
    preserve_message_history: bool = False,
    managed_runtime_request: bool = False,
    reasoning_effort: ReasoningEffort | None = None,
    force_reasoning_effort: bool = False,
    sdk_request: bool = False,
    request_timeout: dict[str, float | None] | None = None,
    retain_image_preview: bool = True,
    trace_request_body: dict[str, Any] | None = None,
    upstream_transport: httpx.AsyncBaseTransport | None = None,
    on_text_delta: Callable[[str], Awaitable[None]] | None = None,
    native_stream_events: bool = False,
    native_text_only: bool = True,
    native_gateway: bool = False,
) -> JSONResponse | StreamingResponse:
    # Route to the selected provider, record the trace, and forward the payload. The gateway never
    # manufactures an LLM answer. Provider policies adapt generation controls after routing;
    # message cleanup remains limited to Galaris-owned conversations.
    from .message_cleanup import clean_request_messages

    await require_managed_runtime_context(managed_runtime_request, task_id)

    private_input = trace_request_body is not None
    durable_body = as_dict(compact_trace_images(trace_request_body, retain_preview=False)) if private_input else None
    if not preserve_message_history:
        body["messages"] = clean_request_messages(body.get("messages"))
    forwarded = dict(body)
    requested_model = str(body.get("model") or "")
    async with get_db_session():
        cancelled_message = await tr("llm_api.client_disconnected") if body.get("stream") else ""
        task_reasoning = (
            await resolve_task_reasoning_effort(task_id, agent_run_id)
            if route_executor_model
            else TaskReasoningPolicy(resolved=False)
        )
        configured_reasoning = (
            task_reasoning.effort if task_reasoning.resolved else reasoning_effort
        )
        applied_reasoning = effective_reasoning_effort(
            (
                reasoning_effort
                if force_reasoning_effort and reasoning_effort is not None
                else forwarded.get("reasoning_effort")
            ),
            configured=configured_reasoning,
            force=force_reasoning_effort,
        )
        if applied_reasoning is not None and not sdk_request:
            forwarded["reasoning_effort"] = applied_reasoning
        task_llm = (
            None
            if llm_override is not None or not route_executor_model
            else await resolve_task_executor_llm(task_id)
        )
        llm = llm_override or task_llm or await resolve_proxy_llm(
            body.get("model"),
            agent_id=agent_id,
        )
        provider_data = await llm_provider_service.get_provider_with_decrypted_key(llm.llm_provider_id)
        if provider_data is None:
            raise LookupError(
                render_prompt(
                    await tr("llm_api.errors.provider_for_llm_not_found"),
                    llm_code=llm.code,
                )
            )
        provider, api_key = provider_data
        if not provider.is_active:
            raise ProviderUnavailableError(
                render_prompt(
                    await tr("llm_api.errors.provider_inactive"),
                    provider_name=provider.name,
                )
            )
        requester_user_id = await enforce_subscription_access(
            provider,
            task_id=task_id,
            conversation_round_id=conversation_round_id,
            process_run_id=process_run_id,
        )
        connection = provider_connection(provider, api_key)
        transport = chat_transport_for(connection)
        _remove_galaris_fields(forwarded)
        parameter_policy = request_parameter_policy_for(connection, llm.llm_name)
        forwarded = await apply_generation_capacity(
            forwarded, connection, llm.llm_name, parameter_policy, "chat",
        )
        forwarded = adapt_request_parameters(
            forwarded, parameter_policy, "chat",
        )

        stream = bool(forwarded.get("stream", False))
        native_stream = upstream_transport is not None and stream and not sdk_request and native_text_only
        if native_stream_events and not native_stream:
            raise ValueError("Native chat events require a streaming native transport.")
        bridge_transport_nonstream = (
            transport is not None and transport.stream_only and not stream
        )
        if upstream_transport is not None and transport is not None:
            raise ValueError("The native transport requires a Chat Completions provider.")

        if purpose is None:
            if managed_runtime_request:
                from .purposes import LLMCallPurpose

                purpose = LLMCallPurpose.AGENT_EXEC
            elif process_run_id is not None:
                from .purposes import LLMCallPurpose

                purpose = LLMCallPurpose.PROCESS_EXEC

        deadline = LLMCallDeadline()
        async def start_call(trace_body: dict[str, Any]) -> LLMCall:
            return await llm_call_service.create_running_call(
                purpose=purpose,
                task_id=task_id,
                task_attempt_id=task_attempt_id,
                agent_run_id=agent_run_id,
                conversation_round_id=conversation_round_id,
                process_run_id=process_run_id,
                requester_user_id=requester_user_id,
                agent_id=agent_id,
                llm_id=llm.id,
                provider_name=provider.name,
                provider_code=provider.catalog_code or (
                    provider.provider_type
                    if provider.provider_type != "openai_compatible"
                    else None
                ),
                requested_model=requested_model,
                effective_model=llm.llm_name,
                reasoning_effort=applied_reasoning,
                stream=stream,
                request_body=(
                    durable_body if durable_body is not None else
                    trace_body if retain_image_preview else compact_trace_images(trace_body, retain_preview=False)
                ),
                is_subscription=bool(getattr(llm, "is_subscription", False)),
                sdk_request=sdk_request,
            )

        call = await start_call(body)

    async def restart_call(rejected: httpx.Response, retry_body: dict[str, Any]) -> None:
        nonlocal call
        await llm_call_service.finalize_call(
            call.id, trace={"upstream_request_id": rejected.headers.get("x-request-id")}, status="error",
            error=f"Provider rejected the request (HTTP {rejected.status_code}).",
        )
        async with get_db_session():
            call = await start_call(retry_body)

    capture = text_call_capture.get()
    before_retry = restart_call if capture is not None and capture.embedded_origin is not None else None
    embedded_origin = capture.embedded_origin if capture is not None else None
    expects_embedded_output = embedded_origin is not None and purpose == embedded_origin.purpose

    forwarded["model"] = llm.llm_name
    forwarded.pop("galaris_task_id", None)
    forwarded.pop("galaris_agent_run_id", None)
    forwarded.pop("galaris_conversation_round_id", None)
    forwarded.pop("galaris_process_run_id", None)
    forwarded.pop("galaris_correlation_id", None)
    forwarded.pop("galaris_workflow_id", None)
    forwarded.pop("galaris_engine_run_id", None)
    forwarded.pop("galaris_effort", None)
    forwarded.pop("galaris_executor_llm_tier", None)
    forwarded.pop("galaris_llm_tier", None)
    forwarded.pop("galaris_llm_id", None)
    forwarded.pop("galaris_reasoning_effort", None)
    forwarded.pop("galaris_force_reasoning_effort", None)

    base_url = openai_protocol_base_url(connection)
    canonical_forwarded = dict(forwarded)
    timeout = PROXY_TIMEOUT if request_timeout is None else httpx.Timeout(**request_timeout)
    client = (httpx.AsyncClient(timeout=timeout) if upstream_transport is None
              else httpx.AsyncClient(timeout=timeout, transport=upstream_transport))
    upstream_stream = stream or bridge_transport_nonstream
    try:
        async with deadline.enforce():
            if transport is not None:
                # Provider credential lookup can open a transaction. End it
                # before the network stream instead of retaining the caller's pool slot.
                async with get_db_session():
                    prepared = await transport.prepare_request(
                        provider.id,
                        connection,
                        canonical_forwarded,
                        force_stream=bridge_transport_nonstream,
                    )
                headers = prepared.headers
                forwarded = prepared.body
                endpoint = prepared.endpoint
                if bridge_transport_nonstream:
                    logger.info(
                        "LLM proxy: bridging a non-streaming call through a stream-only "
                        "provider task={} agent={}",
                        task_id,
                        agent_id,
                    )
            else:
                headers = {"Content-Type": "application/json"}
                if api_key:
                    headers["Authorization"] = f"Bearer {api_key}"
                endpoint = f"{base_url}/chat/completions"
            if native_stream:
                # This pilot admits one physical request and does not renegotiate it.
                upstream = await client.send(
                    client.build_request("POST", endpoint, headers=headers, json=forwarded), stream=True,
                )
            else:
                upstream = await _send_best_effort(
                    client, endpoint, headers, forwarded, stream=upstream_stream, before_retry=before_retry,
                )
            if transport is not None and upstream.status_code == 401:
                await upstream.aclose()
                rejected = upstream
                async with get_db_session():
                    prepared = await transport.prepare_request(
                        provider.id,
                        connection,
                        canonical_forwarded,
                        force_refresh=True,
                        force_stream=bridge_transport_nonstream,
                    )
                headers = prepared.headers
                forwarded = prepared.body
                endpoint = prepared.endpoint
                if before_retry is not None:
                    await before_retry(rejected, forwarded)
                upstream = await _send_best_effort(
                    client, endpoint, headers, forwarded, stream=upstream_stream, before_retry=before_retry,
                )
            if stream and call.deep_submission_id is not None and upstream.is_success:
                if receipt := upstream.headers.get("x-request-id"):
                    await llm_call_service.record_provider_receipt(call.id, receipt)
    except asyncio.CancelledError:
        await _finish_cancelled_request(client, call.id, llm)
        raise
    except (ProviderAuthenticationError, EmbeddedRequestLimitExceeded, ChildWaitRequested) as exc:
        error = _private_provider_exception(exc, llm.llm_name) if private_input else exc
        await client.aclose()
        await llm_call_service.finalize_call(
            call.id,
            trace={},
            status="error",
            error=str(error),
            input_rate=llm.cost_per_input_token,
            cached_input_rate=llm.cost_per_cached_input_token,
            output_rate=llm.cost_per_output_token,
        )
        if private_input:
            raise error from None
        raise
    except Exception as exc:
        error = _private_provider_exception(exc, llm.llm_name) if private_input else exc
        await client.aclose()
        await llm_call_service.finalize_call(
            call.id,
            trace={},
            status="error",
            error=str(error),
            input_rate=llm.cost_per_input_token,
            cached_input_rate=llm.cost_per_cached_input_token,
            output_rate=llm.cost_per_output_token,
        )
        if private_input:
            raise error from None
        if sdk_request and isinstance(exc, httpx.TransportError):
            raise
        if native_stream and isinstance(exc, (httpx.TransportError, LLMCallTimeoutError)):
            raise
        raise RuntimeError(render_prompt(
            await tr("llm_api.errors.provider_connection_error"), error=exc
        )) from exc

    if private_input and not upstream.is_success:
        return await _reject_private_provider_response(upstream, client, call.id, llm)

    if not stream:
        try:
            if bridge_transport_nonstream and upstream.is_success:
                try:
                    adapter = (
                        transport.create_stream_adapter(llm.llm_name)
                        if transport is not None
                        else None
                    )
                    if adapter is None:
                        raise RuntimeError(
                            "the provider did not supply its required stream adapter"
                        )
                    payload, raw_response = await _consume_adapted_stream_as_completion(
                        upstream,
                        model=llm.llm_name,
                        adapter=adapter,
                        deadline=deadline,
                    )
                except Exception as exc:
                    error = _private_provider_exception(exc, llm.llm_name) if private_input else exc
                    await llm_call_service.finalize_call(
                        call.id,
                        trace={},
                        raw_response="",
                        status="error",
                        error=str(error),
                        input_rate=llm.cost_per_input_token,
                        cached_input_rate=llm.cost_per_cached_input_token,
                        output_rate=llm.cost_per_output_token,
                    )
                    if private_input:
                        raise error from None
                    raise RuntimeError(render_prompt(
                        await tr("llm_api.errors.provider_connection_error"),
                        error=exc,
                    )) from exc
            else:
                raw = await upstream.aread()
                raw_response = raw.decode("utf-8", errors="replace")
                try:
                    decoded = json.loads(raw)
                    payload = as_dict(decoded) if isinstance(decoded, dict) else {"data": decoded}
                except json.JSONDecodeError:
                    payload = {"error": {"message": raw.decode(errors="replace")}}
                if transport is not None and upstream.is_success:
                    payload = transport.normalize_response(
                        payload,
                        model=llm.llm_name,
                    )
            provider_success = _upstream_response_succeeded(upstream.is_success, payload)
            trace = (
                response_trace(
                    payload,
                    unwrap_deferred_tools=unwrap_deferred_tools,
                )
                if provider_success
                else {}
            )
            empty_answer = (expects_embedded_output and trace.get("finish_reason") == "stop"
                            and not trace.get("tool_calls") and not str(trace.get("response_text") or "").strip())
            native_tool_request = (bool(body.get("tools")) and body.get("tool_choice") != "none"
                                   and trace.get("finish_reason") == "tool_calls" and bool(trace.get("tool_calls")))
            incomplete_native_answer = (upstream_transport is not None and not sdk_request and not native_gateway and provider_success
                                        and not native_tool_request and (
                                            trace.get("finish_reason") != "stop" or bool(trace.get("tool_calls"))
                                        ))
            provider_success = provider_success and not empty_answer and not incomplete_native_answer
            if empty_answer or incomplete_native_answer:
                payload = {"error": {"message": _EMPTY_EMBEDDED_ANSWER if empty_answer else
                                     "The provider returned an incomplete native chat turn."}}
            error_detail = None
            if private_input:
                payload = (_without_input_echoes(payload) if provider_success else
                           {"error": {"message": _PRIVATE_PROVIDER_ERROR}})
                raw_response = json.dumps(payload, ensure_ascii=False) if provider_success else ""
                if not provider_success:
                    error_detail = _PRIVATE_PROVIDER_ERROR
            elif not provider_success:
                error_detail = _EMPTY_EMBEDDED_ANSWER if empty_answer else str(payload.get("error") or payload)
            await llm_call_service.finalize_call(
                call.id,
                trace=trace if provider_success or not private_input else {},
                raw_response=raw_response,
                status="completed" if provider_success else "error",
                error=error_detail,
                input_rate=llm.cost_per_input_token,
                cached_input_rate=llm.cost_per_cached_input_token,
                output_rate=llm.cost_per_output_token,
            )
            return JSONResponse(
                content=payload,
                status_code=(
                    upstream.status_code
                    if provider_success or not upstream.is_success
                    else 502
                ),
                headers=_response_headers(upstream, call.id),
            )
        finally:
            await upstream.aclose()
            await client.aclose()

    if not upstream.is_success:
        raw = await upstream.aread()
        await upstream.aclose()
        await client.aclose()
        message = raw.decode(errors="replace")
        await llm_call_service.finalize_call(
            call.id,
            trace={},
            raw_response=message,
            status="error",
            error=message,
            input_rate=llm.cost_per_input_token,
            cached_input_rate=llm.cost_per_cached_input_token,
            output_rate=llm.cost_per_output_token,
        )
        try:
            decoded = json.loads(raw)
            payload = as_dict(decoded) if isinstance(decoded, dict) else {"data": decoded}
        except json.JSONDecodeError:
            payload = {"error": {"message": message}}
        return JSONResponse(content=payload, status_code=upstream.status_code, headers=_response_headers(upstream, call.id))

    trace = StreamTrace()
    stream_adapter = (
        transport.create_stream_adapter(llm.llm_name)
        if transport is not None
        else None
    )

    async def relay() -> AsyncIterator[bytes]:
        first_token_at: datetime | None = None
        error: str | None = None
        status = "completed"
        stream_completed = False
        updates = StreamUpdates(call.id, lambda: dict(
            trace=trace.result(unwrap_deferred_tools=unwrap_deferred_tools),
            first_token_at=first_token_at,
            input_rate=llm.cost_per_input_token,
            cached_input_rate=llm.cost_per_cached_input_token,
            output_rate=llm.cost_per_output_token,
        ))

        async def track_payload(payload: dict[str, Any], *, native_text: str | None = None) -> None:
            nonlocal first_token_at
            if (failure := payload.get("error")) is not None:
                # HTTP 200 can still end with an SSE provider error. Fail the
                # physical call before forwarding it, so accounting and failover
                # see the same terminal outcome as the SDK.
                if native_stream and isinstance(payload.get("usage"), dict):
                    trace.add_payload({"usage": payload["usage"]})
                if status_code := provider_stream_error_status(failure):
                    raise ProviderHTTPError(status_code, llm.llm_name, "The provider sent an error during generation.")
                if native_stream:
                    raise NativeChatStreamError("The provider sent an error during native text generation.")
                raise RuntimeError("The provider sent an unclassified error during generation.")
            if native_stream and not native_stream_events:
                native_text = _native_text_delta(payload, finish_reason=trace.finish_reason)
            changed = trace.add_payload(payload)
            if first_token_at is None and changed:
                first_token_at = datetime.now(timezone.utc)
            if changed:
                updates.changed()
            if native_text and on_text_delta is not None:
                await on_text_delta(native_text)

        def check_terminal_output() -> None:
            if native_stream and (trace.finish_reason != "stop" or not any(part.strip() for part in trace.response_parts)):
                raise NativeChatStreamError("The native chat stream did not finish with a complete text answer.")
            if (expects_embedded_output and trace.finish_reason == "stop" and not trace.tools
                    and not any(part.strip() for part in trace.response_parts)):
                raise ProviderUnavailableError(_EMPTY_EMBEDDED_ANSWER)

        try:
            if native_stream_events:
                async for line in deadline.iterate(upstream.aiter_lines(), completed=lambda: stream_completed):
                    try:
                        frame = _NATIVE_CHAT_FRAME.validate_json(line)
                    except ValidationError:
                        raise NativeChatStreamError("Invalid frame from the Rust chat stream.") from None
                    if isinstance(frame, _NativeChatFailure):
                        raise NativeChatStreamError(frame.message)
                    if stream_completed:
                        raise NativeChatStreamError("Data followed the Rust chat stream terminator.")
                    if isinstance(frame, _NativeChatChunk):
                        await track_payload(frame.payload, native_text=frame.text)
                    else:
                        stream_completed = True
                        yield b"data: [DONE]\n\n"
                if not stream_completed:
                    raise NativeChatStreamError("The Rust chat stream ended without a terminal frame.")
            elif stream_adapter is not None:
                async for line in deadline.iterate(upstream.aiter_lines(), completed=lambda: bool(stream_adapter and stream_adapter.terminal)):
                    decoded_event: dict[str, Any] | None = None
                    if line.startswith("data:"):
                        data = line[5:].strip()
                        if data and data != "[DONE]":
                            try:
                                decoded = json.loads(data)
                            except json.JSONDecodeError:
                                decoded = None
                            if isinstance(decoded, dict):
                                decoded_event = as_dict(decoded)
                    if stream_adapter.terminal:
                        continue
                    if decoded_event is None:
                        continue
                    for payload in stream_adapter.convert(decoded_event):
                        await track_payload(payload)
                        serialized = json.dumps(
                            payload,
                            ensure_ascii=False,
                            separators=(",", ":"),
                        )
                        yield f"data: {serialized}\n\n".encode("utf-8")
                if not stream_adapter.terminal:
                    raise RuntimeError(
                        "the provider stream ended before its terminal response"
                    )
                check_terminal_output()
                stream_completed = True
                yield b"data: [DONE]\n\n"
            else:
                received_done = False
                async for line in deadline.iterate(
                    upstream.aiter_lines(), completed=lambda: received_done if native_stream else bool(trace.finish_reason),
                ):
                    if native_stream and received_done and line.startswith("data:"):
                        raise NativeChatStreamError("Data followed the native chat stream terminator.")
                    if line.startswith("data:") and line[5:].strip() == "[DONE]":
                        check_terminal_output()
                        received_done = True
                        stream_completed = True
                    if line.startswith("data:") and line[5:].strip() != "[DONE]":
                        try:
                            decoded = json.loads(line[5:].strip())
                            if not isinstance(decoded, dict):
                                if native_stream or private_input:
                                    raise NativeChatStreamError("Invalid native chat stream data.")
                                yield (line + "\n").encode("utf-8")
                                continue
                            payload = as_dict(decoded)
                            if private_input:
                                # Keep generated choices and usage, not upstream echoes of the input.
                                payload = _without_input_echoes(payload)
                                line = "data: " + json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
                            await track_payload(payload)
                        except json.JSONDecodeError:
                            if native_stream or private_input:
                                raise NativeChatStreamError("Invalid native chat stream JSON.") from None
                    yield (line + "\n").encode("utf-8")
                if not received_done:
                    if native_stream:
                        raise NativeChatStreamError("The native chat stream ended without its terminator.")
                    if not trace.finish_reason:
                        raise RuntimeError("the provider stream ended before its terminal response")
                    check_terminal_output()
                stream_completed = True
        except asyncio.CancelledError:
            # Some clients disconnect after the terminal chunk without waiting for SSE [DONE].
            # A provider finish reason proves generation completed, so do not turn successful
            # work and tool effects into a task error.
            completed_on_cancel = stream_completed if native_stream else bool(trace.finish_reason)
            if completed_on_cancel:
                status = "completed"
                error = None
            else:
                status = "cancelled"
                error = cancelled_message
            raise
        except Exception as exc:
            status = "error"
            if private_input:
                safe_error = _private_provider_exception(exc, llm.llm_name)
                error = str(safe_error)
                raise safe_error from None
            error = str(exc)
            raise
        finally:
            if status == "completed" and not stream_completed and (native_stream or not trace.finish_reason):
                # ASGI may close an async body iterator with GeneratorExit rather than
                # CancelledError. An incomplete stream must still stop being reported as
                # a live LLM call immediately.
                status = "cancelled"
                error = "LLM stream closed before a terminal provider response."

            async def finalize_trace() -> None:
                await updates.close()
                await llm_call_service.finalize_call(
                    call.id,
                    trace=trace.result(
                        unwrap_deferred_tools=unwrap_deferred_tools,
                    ),
                    raw_response=_serialized_final_chat_completion(
                        trace,
                        model=llm.llm_name,
                    ),
                    status=status,
                    error=error,
                    input_rate=llm.cost_per_input_token,
                    cached_input_rate=llm.cost_per_cached_input_token,
                    output_rate=llm.cost_per_output_token,
                    first_token_at=first_token_at,
                )

            # Persist the terminal trace before potentially slow HTTP shutdown. In the
            # incident this ordering left a cancelled provider call marked ``running`` for
            # another complete Task timeout window.
            await _run_stream_cleanup(
                finalize_trace,
                call_id=call.id,
                operation_name="trace finalization",
            )

            async def close_transport() -> None:
                await upstream.aclose()
                await client.aclose()

            await _run_stream_cleanup(
                close_transport,
                call_id=call.id,
                operation_name="upstream cleanup",
            )

    response_headers = {
        "Cache-Control": "no-cache",
        "X-Accel-Buffering": "no",
        "X-Galaris-LLM-Call-Id": str(call.id),
    }
    return StreamingResponse(relay(), media_type="text/event-stream", headers=response_headers)


async def proxy_responses(
    body: dict[str, Any],
    *,
    operation: ResponsesOperation = "create",
    purpose: str | None = None,
    task_id: UUID | None,
    task_attempt_id: UUID | None = None,
    agent_run_id: UUID | None = None,
    conversation_round_id: UUID | None = None,
    process_run_id: UUID | None = None,
    agent_id: int | None = None,
    model_code: str | None = None,
    llm_override: LLM | None = None,
    route_executor_model: bool = True,
    managed_runtime_request: bool = False,
    reasoning_effort: ReasoningEffort | None = None,
    force_reasoning_effort: bool = False,
    sdk_request: bool = False,
    request_timeout: dict[str, float | None] | None = None,
    trace_request_body: dict[str, Any] | None = None,
    upstream_transport: httpx.AsyncBaseTransport | None = None,
    stream_arguments_normalized: bool = False,
) -> JSONResponse | StreamingResponse:
    """Forward a native Responses call and persist one correlated ``LLMCall``."""

    await require_managed_runtime_context(managed_runtime_request, task_id)
    if operation == "compact" and body.get("stream"):
        raise ValueError("Responses compaction does not support streaming.")

    requested_model = str(model_code or body.get("model") or "")
    forwarded = dict(body)
    private_input = trace_request_body is not None
    trace_source = (as_dict(compact_trace_images(trace_request_body, retain_preview=False))
                    if private_input else body)
    trace_body = {"messages": responses_request_messages(trace_source)}
    async with get_db_session():
        cancelled_message = await tr("llm_api.client_disconnected") if body.get("stream") else ""
        task_reasoning = (
            await resolve_task_reasoning_effort(task_id, agent_run_id)
            if route_executor_model
            else TaskReasoningPolicy(resolved=False)
        )
        configured_reasoning = (
            task_reasoning.effort if task_reasoning.resolved else reasoning_effort
        )
        applied_reasoning = (
            None
            if operation == "compact"
            else effective_reasoning_effort(
                (
                    reasoning_effort
                    if force_reasoning_effort and reasoning_effort is not None
                    else as_dict(forwarded.get("reasoning")).get("effort")
                    or forwarded.get("reasoning_effort")
                ),
                configured=configured_reasoning,
                force=force_reasoning_effort,
            )
        )
        if operation == "compact":
            forwarded.pop("reasoning", None)
        elif applied_reasoning is not None and not sdk_request:
            forwarded["reasoning"] = {
                **as_dict(forwarded.get("reasoning")),
                "effort": applied_reasoning,
            }
        forwarded.pop("reasoning_effort", None)
        task_llm = (
            None
            if llm_override is not None or model_code is not None or not route_executor_model
            else await resolve_task_executor_llm(task_id)
        )
        llm = llm_override or task_llm or await resolve_proxy_llm(
            requested_model,
            agent_id=agent_id,
        )
        provider_data = await llm_provider_service.get_provider_with_decrypted_key(
            llm.llm_provider_id
        )
        if provider_data is None:
            raise LookupError(
                render_prompt(
                    await tr("llm_api.errors.provider_for_llm_not_found"),
                    llm_code=llm.code,
                )
            )
        provider, api_key = provider_data
        if not provider.is_active:
            raise ProviderUnavailableError(
                render_prompt(
                    await tr("llm_api.errors.provider_inactive"),
                    provider_name=provider.name,
                )
            )
        requester_user_id = await enforce_subscription_access(
            provider,
            task_id=task_id,
            conversation_round_id=conversation_round_id,
            process_run_id=process_run_id,
        )
        connection = provider_connection(provider, api_key)
        transport = responses_transport_for(connection)
        if upstream_transport is not None and transport is not None:
            if not supports_native_responses_upstream(transport):
                raise ValueError("The Responses bridge does not support native HTTP transport.")
            if operation == "create" and not sdk_request:
                from .native_responses_route import add_native_reasoning_include

                add_native_reasoning_include(forwarded, connection, llm.llm_name)
        _remove_galaris_fields(forwarded)
        parameter_policy = request_parameter_policy_for(connection, llm.llm_name)
        forwarded = await apply_generation_capacity(
            forwarded, connection, llm.llm_name, parameter_policy,
            "compact" if operation == "compact" else "responses",
        )
        forwarded = adapt_request_parameters(
            forwarded, parameter_policy,
            "compact" if operation == "compact" else "responses",
        )
        stream = operation == "create" and bool(forwarded.get("stream", False))

        if purpose is None:
            if managed_runtime_request:
                from .purposes import LLMCallPurpose

                purpose = LLMCallPurpose.AGENT_EXEC
            elif process_run_id is not None:
                from .purposes import LLMCallPurpose

                purpose = LLMCallPurpose.PROCESS_EXEC

        deadline = LLMCallDeadline()
        call = await llm_call_service.create_running_call(
            purpose=purpose,
            task_id=task_id,
            task_attempt_id=task_attempt_id,
            sdk_request=sdk_request,
            agent_run_id=agent_run_id,
            conversation_round_id=conversation_round_id,
            process_run_id=process_run_id,
            requester_user_id=requester_user_id,
            agent_id=agent_id,
            llm_id=llm.id,
            provider_name=provider.name,
            provider_code=provider.catalog_code or (
                provider.provider_type
                if provider.provider_type != "openai_compatible"
                else None
            ),
            requested_model=requested_model,
            effective_model=llm.llm_name,
            reasoning_effort=applied_reasoning,
            stream=stream,
            request_body=trace_body,
            is_subscription=bool(getattr(llm, "is_subscription", False)),
        )

    forwarded["model"] = llm.llm_name
    _remove_galaris_fields(forwarded)
    canonical_forwarded = dict(forwarded)
    timeout = PROXY_TIMEOUT if request_timeout is None else httpx.Timeout(**request_timeout)
    client = (httpx.AsyncClient(timeout=timeout) if upstream_transport is None
              else httpx.AsyncClient(timeout=timeout, transport=upstream_transport))
    try:
        async with deadline.enforce():
            if transport is not None:
                async with get_db_session():
                    prepared = await transport.prepare_responses_request(
                        provider.id,
                        connection,
                        canonical_forwarded,
                        operation=operation,
                    )
                endpoint = prepared.endpoint
                headers = prepared.headers
                forwarded = prepared.body
            else:
                suffix = "/responses/compact" if operation == "compact" else "/responses"
                endpoint = f"{openai_protocol_base_url(connection)}{suffix}"
                headers = {"Content-Type": "application/json"}
                if api_key:
                    headers["Authorization"] = f"Bearer {api_key}"
            upstream_stream = operation == "create" and bool(forwarded.get("stream", False))
            upstream = await _send_best_effort(client, endpoint, headers, forwarded, stream=upstream_stream)
            if transport is not None and upstream.status_code == 401:
                await upstream.aclose()
                async with get_db_session():
                    prepared = await transport.prepare_responses_request(
                        provider.id,
                        connection,
                        canonical_forwarded,
                        operation=operation,
                        force_refresh=True,
                    )
                upstream_stream = operation == "create" and bool(prepared.body.get("stream", False))
                upstream = await _send_best_effort(
                    client, prepared.endpoint, prepared.headers, prepared.body, stream=upstream_stream,
                )
    except asyncio.CancelledError:
        await _finish_cancelled_request(client, call.id, llm)
        raise
    except ProviderAuthenticationError as exc:
        error = _private_provider_exception(exc, llm.llm_name) if private_input else exc
        await client.aclose()
        await llm_call_service.finalize_call(
            call.id,
            trace={},
            status="error",
            error=str(error),
            input_rate=llm.cost_per_input_token,
            cached_input_rate=llm.cost_per_cached_input_token,
            output_rate=llm.cost_per_output_token,
        )
        if private_input:
            raise error from None
        raise
    except Exception as exc:
        error = _private_provider_exception(exc, llm.llm_name) if private_input else exc
        await client.aclose()
        await llm_call_service.finalize_call(
            call.id,
            trace={},
            status="error",
            error=str(error),
            input_rate=llm.cost_per_input_token,
            cached_input_rate=llm.cost_per_cached_input_token,
            output_rate=llm.cost_per_output_token,
        )
        if private_input:
            raise error from None
        if sdk_request and isinstance(exc, httpx.TransportError):
            raise
        raise RuntimeError(
            render_prompt(await tr("llm_api.errors.provider_connection_error"), error=exc)
        ) from exc

    if private_input and not upstream.is_success:
        return await _reject_private_provider_response(upstream, client, call.id, llm)

    if not stream and not upstream_stream:
        try:
            raw = await upstream.aread()
            raw_response = raw.decode("utf-8", errors="replace")
            try:
                decoded = json.loads(raw)
                payload = as_dict(decoded) if isinstance(decoded, dict) else {"data": decoded}
            except json.JSONDecodeError:
                payload = {"error": {"message": raw.decode(errors="replace")}}
            provider_success = _upstream_response_succeeded(upstream.is_success, payload)
            response_status = str(payload.get("status") or "").lower()
            provider_success = provider_success and response_status != "failed"
            trace = responses_response_trace(payload) if provider_success else {}
            error_detail = None
            if private_input:
                payload = (_without_input_echoes(payload) if provider_success else
                           {"error": {"message": _PRIVATE_PROVIDER_ERROR}})
                raw_response = json.dumps(payload, ensure_ascii=False) if provider_success else ""
                if not provider_success:
                    error_detail = _PRIVATE_PROVIDER_ERROR
            elif not provider_success:
                error_detail = str(payload.get("error") or payload)
            await llm_call_service.finalize_call(
                call.id,
                trace=trace,
                raw_response=raw_response,
                status="completed" if provider_success else "error",
                error=error_detail,
                input_rate=llm.cost_per_input_token,
                cached_input_rate=llm.cost_per_cached_input_token,
                output_rate=llm.cost_per_output_token,
            )
            return JSONResponse(
                content=payload,
                status_code=(
                    upstream.status_code
                    if provider_success or not upstream.is_success
                    else 502
                ),
                headers=_response_headers(upstream, call.id),
            )
        finally:
            await upstream.aclose()
            await client.aclose()

    if not upstream.is_success:
        raw = await upstream.aread()
        await upstream.aclose()
        await client.aclose()
        message = raw.decode(errors="replace")
        await llm_call_service.finalize_call(
            call.id,
            trace={},
            raw_response=message,
            status="error",
            error=message,
            input_rate=llm.cost_per_input_token,
            cached_input_rate=llm.cost_per_cached_input_token,
            output_rate=llm.cost_per_output_token,
        )
        try:
            decoded = json.loads(raw)
            payload = as_dict(decoded) if isinstance(decoded, dict) else {"data": decoded}
        except json.JSONDecodeError:
            payload = {"error": {"message": message}}
        return JSONResponse(content=payload, status_code=upstream.status_code, headers=_response_headers(upstream, call.id))

    stream_trace = ResponsesStreamTrace()
    async def relay_responses() -> AsyncGenerator[bytes, None]:
        first_token_at: datetime | None = None
        status = "completed"
        error: str | None = None
        stream_completed = False
        updates = StreamUpdates(call.id, lambda: dict(
            trace=stream_trace.result(), first_token_at=first_token_at,
            input_rate=llm.cost_per_input_token,
            cached_input_rate=llm.cost_per_cached_input_token,
            output_rate=llm.cost_per_output_token,
        ))
        try:
            lines = deadline.iterate(upstream.aiter_lines(), completed=lambda: stream_trace.terminal)
            frames = lines if stream_arguments_normalized else complete_function_argument_deltas(lines)
            async for line in frames:
                decoded_event: dict[str, Any] | None = None
                if line.startswith("data:"):
                    data = line[5:].strip()
                    if data and data != "[DONE]":
                        try:
                            decoded = json.loads(data)
                        except json.JSONDecodeError:
                            decoded = None
                        if private_input and not isinstance(decoded, dict):
                            raise RuntimeError(_PRIVATE_PROVIDER_ERROR)
                        if isinstance(decoded, dict):
                            decoded_event = as_dict(decoded)
                            if private_input:
                                response = as_dict(decoded_event.get("response"))
                                if decoded_event.get("type") in {"error", "response.failed"}:
                                    failure = as_dict(decoded_event.get("error") or response.get("error") or decoded_event)
                                    if status_code := provider_stream_error_status(failure):
                                        raise ProviderHTTPError(status_code, llm.llm_name, _PRIVATE_PROVIDER_ERROR)
                                    raise RuntimeError(_PRIVATE_PROVIDER_ERROR)
                                decoded_event = _without_input_echoes(decoded_event)
                                if "response" in decoded_event:
                                    decoded_event["response"] = _without_input_echoes(response)
                                line = "data: " + json.dumps(decoded_event, ensure_ascii=False, separators=(",", ":"))
                            changed = stream_trace.add_event(decoded_event)
                            if changed and first_token_at is None:
                                first_token_at = datetime.now(timezone.utc)
                            if changed:
                                updates.changed()
                yield (line + "\n").encode("utf-8")
            if not stream_trace.terminal:
                raise RuntimeError("the Responses stream ended before its terminal event")
            stream_completed = True
            if stream_trace.error is not None:
                # An SDK may accept an incomplete function call from response.failed.
                # Propagate the terminal failure so it cannot publish a successful result.
                raise RuntimeError(stream_trace.error)
        except asyncio.CancelledError:
            if stream_trace.terminal:
                status = "error" if stream_trace.error else "completed"
                error = stream_trace.error
            else:
                status = "cancelled"
                error = cancelled_message
            raise
        except Exception as exc:
            status = "error"
            if private_input:
                safe_error = _private_provider_exception(exc, llm.llm_name)
                error = str(safe_error)
                raise safe_error from None
            error = str(exc)
            raise
        finally:
            if status == "completed" and not stream_completed and not stream_trace.terminal:
                status = "cancelled"
                error = "Responses stream closed before a terminal provider response."

            async def finalize_trace() -> None:
                await updates.close()
                await llm_call_service.finalize_call(
                    call.id,
                    trace=stream_trace.result(),
                    raw_response=_serialized_final_responses_result(stream_trace),
                    status=status,
                    error=error,
                    input_rate=llm.cost_per_input_token,
                    cached_input_rate=llm.cost_per_cached_input_token,
                    output_rate=llm.cost_per_output_token,
                    first_token_at=first_token_at,
                )

            await _run_stream_cleanup(
                finalize_trace,
                call_id=call.id,
                operation_name="Responses trace finalization",
            )

            async def close_transport() -> None:
                await upstream.aclose()
                await client.aclose()

            await _run_stream_cleanup(
                close_transport,
                call_id=call.id,
                operation_name="Responses upstream cleanup",
            )

    if not stream:
        # Preserve the caller's JSON contract, including structured tool output.
        # Reuse the streaming trace and cleanup path; never return partial output.
        try:
            async for _chunk in relay_responses():
                pass
        except Exception:
            return JSONResponse(
                content={"error": {"message": "Responses stream interrupted before a complete result."}},
                status_code=502,
                headers=_response_headers(upstream, call.id),
            )
        return JSONResponse(
            content=stream_trace.terminal_response or {"error": {"message": stream_trace.error}},
            status_code=502 if stream_trace.error else 200,
            headers=_response_headers(upstream, call.id),
        )

    return OwnedResponsesStream(
        relay_responses(),
        abandon=lambda: _finish_cancelled_request(client, call.id, llm, upstream=upstream),
        headers={
            "Cache-Control": "no-cache",
            "X-Accel-Buffering": "no",
            "X-Galaris-LLM-Call-Id": str(call.id),
        },
    )
