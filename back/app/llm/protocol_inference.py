"""Durable provider exchanges shared by the SDK and native harnesses."""

from __future__ import annotations

import asyncio
import base64
import json
import re
from collections.abc import AsyncGenerator, AsyncIterator, Awaitable, Callable, Generator
from contextlib import aclosing, contextmanager, suppress
from pathlib import Path
from time import monotonic
from typing import Any, Literal
from uuid import UUID, uuid4

import anyio
import httpx
import httpx2
from fastapi.responses import JSONResponse, StreamingResponse
from sqlalchemy import and_, or_, select

from app.agent.contracts import AIMessage, AIResult, ChildWaitRequested, ConsoleReceiptRequired, ToolAuthorizationPending
from core.database import get_db, release_db_transaction
from core.native_runtime import RuntimeFeature, runtime_binary
from core.util import as_dict, as_list
from . import inference_execution as execution, inference_reader, inference_store, llm_service, model_usages, proxy_service
from .accounting_scope import record_persisted_call_cost
from .call_capture import TextCallCapture, text_call_capture
from .budget import BudgetUnavailable
from .contracts import InferenceEvent, ProtocolInferenceRequest, TaskProtocolRejection
from .embedded_runtime import (
    EmbeddedDeepInference, EmbeddedInferenceOrigin, EmbeddedRequestLimitExceeded, EmbeddedRoundInference,
    EmbeddedTaskInference, bind_embedded_call, current_media_inference_origin,
)
from .inference_journal import persist_events
from .correlation import current_conversation_rust_transport, current_deep_session
from .models import LLMCall, LLMInferenceAttempt
from .provider_models import LLM
from .purposes import LLMCallPurpose
from .subscription_policy import (
    MailSubscriptionAccessError, SubscriptionAccessError, allows_automatic_subscription_fallback,
)
from .provider_facade import ProviderAuthenticationError, ProviderUnavailableError, ReasoningEffort
from .profile_gateway import profile_error, resolve_profile_model
from .rust_wire import record_completion, record_stream
from .provider_errors import NativeTurnStreamError, ProviderHTTPError
from .trace import extract_prompts
from .profile_route import (
    ProfileFallbackRoute, fallback_route_scope, profile_fallback_route,
    profile_fallback_reason,
    provider_failure_allows_fallback,
)


async def _wire(capture: TextCallCapture, value: dict[str, Any]) -> None:
    if capture.call_id is None:
        raise RuntimeError("The protocol request has no persisted call.")
    await persist_events(capture.call_id, [{"kind": "wire", "wire": value}])


class _WireStream(httpx2.AsyncByteStream):
    def __init__(self, response: StreamingResponse, capture: TextCallCapture) -> None:
        self.response = response
        self.capture = capture
        self._producer: asyncio.Task[None] | None = None
        self._producer_scope: anyio.CancelScope | None = None
        self._iterator = self._iterate()

    def __aiter__(self) -> AsyncIterator[bytes]:
        # The SDK iterates response.stream again to drain HTTP/1.1 after
        # [DONE]. Resume the same reader; a second producer would concurrently
        # enter (and then try to close) the provider's async generator.
        return self._iterator

    async def _iterate(self) -> AsyncGenerator[bytes, None]:
        # One producer owns the provider iterator for its whole lifetime. Moving
        # successive anext calls between tasks would break transport deadlines.
        # Keep read-ahead to one fragment: recovery guards must be able to stop
        # an upstream generation before it runs far ahead of the consumer.
        queue: asyncio.Queue[bytes | Exception | None] = asyncio.Queue(maxsize=1)
        producer_scope = anyio.CancelScope()

        async def produce() -> None:
            with producer_scope:
                try:
                    async for part in self.response.body_iterator:
                        chunk = part.encode() if isinstance(part, str) else bytes(part)
                        for offset in range(0, len(chunk), 65536):
                            await queue.put(chunk[offset:offset + 65536])
                except Exception as exc:
                    await queue.put(exc)
                else:
                    await queue.put(None)

        producer = asyncio.create_task(produce(), name="llm-protocol-buffer")
        self._producer = producer
        self._producer_scope = producer_scope
        loop = asyncio.get_running_loop()
        carry: bytes | None = None
        try:
            while True:
                item = carry if carry is not None else await queue.get()
                carry = None
                if item is None:
                    return
                if isinstance(item, Exception):
                    raise item
                pending = bytearray(item)
                flush_at = loop.time() + 0.05
                terminal: Exception | None = None
                finished = False
                while len(pending) < 65536:
                    try:
                        async with asyncio.timeout(max(0.0, flush_at - loop.time())):
                            item = await queue.get()
                    except TimeoutError:
                        break
                    if item is None or isinstance(item, Exception):
                        terminal = item
                        finished = True
                        break
                    remaining = 65536 - len(pending)
                    pending.extend(item[:remaining])
                    if len(item) > remaining:
                        carry = item[remaining:]
                        break
                chunk = bytes(pending)
                await _wire(self.capture, {"phase": "chunk", "data": base64.b64encode(chunk).decode()})
                yield chunk
                if terminal is not None:
                    raise terminal
                if finished:
                    return
        finally:
            # Respect the proxy's bounded, shielded trace finalization even
            # when the SDK's drain deadline expires after a terminal frame.
            producer_scope.cancel()
            with anyio.CancelScope(shield=True):
                await asyncio.gather(producer, return_exceptions=True)
            if self._producer is producer:
                self._producer = None
                self._producer_scope = None

    async def aclose(self) -> None:
        producer = self._producer
        if producer is not None:
            assert self._producer_scope is not None
            self._producer_scope.cancel()
            with anyio.CancelScope(shield=True):
                await asyncio.gather(producer, return_exceptions=True)
            if self._producer is producer:
                self._producer = None
                self._producer_scope = None
        if isinstance(self.response, proxy_service.OwnedResponsesStream):
            await self.response.aclose()
            return
        close = getattr(self.response.body_iterator, "aclose", None)
        if close is not None:
            await close()


class _ProtocolTransport(httpx2.AsyncBaseTransport):
    def __init__(
        self, request: ProtocolInferenceRequest, llm: LLM, capture: TextCallCapture, *, native_responses: bool,
        native_chat: bool = False,
    ) -> None:
        self.request = request
        self.llm = llm
        self.capture = capture
        self.native_responses = native_responses
        self.native_chat = native_chat
        self.used = False
        self.failure: BaseException | None = None

    async def handle_async_request(self, request: httpx2.Request) -> httpx2.Response:
        try:
            return await self.send(request)
        except BaseException as exc:
            self.failure = exc
            raise

    async def send(self, request: httpx2.Request) -> httpx2.Response:
        if self.used:
            raise RuntimeError("A protocol attempt must execute exactly one provider request.")
        self.used = True
        source = self.request
        from .task_fallback import require_task_fallback_authority

        await require_task_fallback_authority(source, self.llm)
        options: dict[str, Any] = dict(
            llm_override=self.llm, task_id=source.task_id, agent_id=source.agent_id,
            task_attempt_id=source.task_attempt_id,
            agent_run_id=source.agent_run_id, conversation_round_id=source.conversation_round_id,
            process_run_id=source.process_run_id, purpose=source.purpose or None,
            reasoning_effort=source.reasoning_effort,
            force_reasoning_effort=source.force_reasoning_effort,
            route_executor_model=False, sdk_request=source.sdk_request,
            managed_runtime_request=source.managed_runtime_request,
            request_timeout=source.request_timeout,
        )
        if source.rust_transport:
            from .rust_chat import rust_protocol_transport

            options["upstream_transport"] = rust_protocol_transport(self.llm, responses_codec=self.native_responses)
        body = source.model_copy(deep=True).body
        if source.task_attachments is not None:
            from inference_composition import compose_task_attachment_body

            options["trace_request_body"] = body
            body = await compose_task_attachment_body(source, self.llm)
            await require_task_fallback_authority(source, self.llm)
        elif source.round_attachments is not None:
            from inference_composition import compose_round_attachment_body

            options["trace_request_body"] = body
            body = await compose_round_attachment_body(source, self.llm)
        if source.protocol == "chat":
            response = await proxy_service.proxy_chat_completion(
                body, unwrap_deferred_tools=source.unwrap_deferred_tools,
                preserve_message_history=source.preserve_message_history,
                retain_image_preview=source.retain_image_preview,
                native_text_only=not self.native_chat, native_gateway=source.rust_chat_gateway, **options,
            )
        else:
            response = await proxy_service.proxy_responses(
                body, operation="compact" if source.protocol == "compact" else "create",
                stream_arguments_normalized=self.native_responses, **options,
            )
        try:
            await _wire(self.capture, {
                "phase": "headers", "status": response.status_code,
                "headers": dict(response.headers), "stream": isinstance(response, StreamingResponse),
            })
        except BaseException:
            # The consumer has not received its stream. Keep ownership of any
            # already-open upstream until journal failure/cancellation closes it.
            if isinstance(response, proxy_service.OwnedResponsesStream):
                await response.aclose()
            raise
        if isinstance(response, StreamingResponse):
            return httpx2.Response(response.status_code, headers=dict(response.headers),
                                   stream=_WireStream(response, self.capture), request=request)
        content = bytes(response.body)
        await _wire(self.capture, {"phase": "body", "data": base64.b64encode(content).decode()})
        return httpx2.Response(response.status_code, headers=dict(response.headers), content=content,
                               request=request)


async def _run_native_stream(
    binary: Path, transport: _ProtocolTransport, result: AIResult,
    *, gateway: bool = False, chat_thinking_tags: tuple[str, str] | None = None,
    responses_structured: bool = False,
    chat_progressive_tools: bool = False,
) -> dict[str, Any]:
    started = monotonic()
    protocol = transport.request.protocol
    if protocol == "compact":
        raise ValueError("Compaction does not have a native stream.")
    endpoint = "responses" if protocol == "responses" else "chat/completions"
    request = httpx2.Request("POST", f"http://inference.invalid/{endpoint}")
    response = await transport.handle_async_request(request)
    try:
        if not response.is_success:
            await response.aread()
            try:
                body = response.json()
            except ValueError:
                body = response.text
            raise ProviderHTTPError(response.status_code, transport.llm.llm_name, body)
        if not isinstance(response.stream, _WireStream):
            raise RuntimeError("The provider did not return a stream.")
        async with aclosing(response.aiter_raw()) as stream:
            return await record_stream(
                binary, protocol, stream, transport.capture, result,
                chat_gateway=protocol == "chat" and (gateway or transport.request.rust_chat_gateway),
                responses_gateway=protocol == "responses" and gateway,
                chat_thinking_tags=chat_thinking_tags,
                chat_progressive_tools=chat_progressive_tools,
                responses_structured=responses_structured,
            )
    finally:
        result.execution_time = monotonic() - started
        with anyio.CancelScope(shield=True):
            await response.aclose()


async def _run_completion(
    transport: _ProtocolTransport, result: AIResult, *, codec: Path | None = None,
) -> None:
    started = monotonic()
    protocol = transport.request.protocol
    if protocol != "compact" and codec is None:
        raise RuntimeError("The admitted Rust completion codec is unavailable.")
    endpoint = {"chat": "chat/completions", "responses": "responses", "compact": "responses/compact"}[protocol]
    response = await transport.handle_async_request(httpx2.Request("POST", f"http://inference.invalid/{endpoint}"))
    try:
        await response.aread()
        if protocol == "compact":
            result.success = response.is_success
            result.result = response.text
            return
        if not response.is_success:
            try:
                body = response.json()
            except ValueError:
                body = response.text
            raise ProviderHTTPError(response.status_code, transport.llm.llm_name, body)
        assert codec is not None
        await record_completion(codec, protocol, response.json(), transport.capture, result)
    finally:
        result.execution_time = monotonic() - started
        with anyio.CancelScope(shield=True):
            await response.aclose()


@contextmanager
def _fence_native_fragments(result: AIResult) -> Generator[None, None, None]:
    """Forbid switching providers after any model fragment has been recorded."""
    try:
        yield
    except Exception as exc:
        # record_stream accumulates each committed fragment before notifying observers.
        if result.messages and not isinstance(exc, NativeTurnStreamError):
            raise NativeTurnStreamError(str(exc) or type(exc).__name__) from exc
        raise


async def run_native_wire_call(
    binary: Path, request: ProtocolInferenceRequest, llm: LLM, capture: TextCallCapture,
    *, plain_text: bool = False, gateway_projection: bool = False,
    chat_thinking_tags: tuple[str, str] | None = None,
) -> dict[str, Any]:
    """Run one provider turn under the existing inference owner and call budget."""
    transport = _ProtocolTransport(
        request, llm, capture, native_responses=request.protocol == "responses" and request.rust_transport,
        native_chat=request.protocol == "chat",
    )
    capture.call_id = None
    capture.request = {**capture.request, "wire_request": request.body, "wire_protocol": request.protocol}
    result = AIResult(prompt=request.prompt, system_prompt=request.system_prompt)
    try:
        with _fence_native_fragments(result):
            reply = await _run_native_stream(
                binary, transport, result, gateway=plain_text or gateway_projection, chat_thinking_tags=chat_thinking_tags,
                responses_structured=gateway_projection and request.protocol == "responses",
                chat_progressive_tools=gateway_projection and request.protocol == "chat",
            )
        if plain_text and (not isinstance(reply.get("text"), str) or not reply["text"] or reply.get("calls")):
            raise RuntimeError("The provider did not return a plain text answer.")
        return reply
    except BaseException as exc:
        result.success = False
        result.metadata.update(error=str(exc) or type(exc).__name__, error_type=type(exc).__name__)
        raise
    finally:
        if capture.call_id is not None:
            result.metadata.update(llm_call_id=str(capture.call_id), stream_decoder="rust")
            with anyio.CancelScope(shield=True):
                events = await persist_events(capture.call_id, [{"kind": "result", "result": result.model_dump(mode="json")}])
                capture.results.append(events[0]["result"])
                await capture.publish_event(events[0])


async def run_protocol(
    request: ProtocolInferenceRequest, *,
    on_event: Callable[[InferenceEvent], Awaitable[None]],
) -> AIResult:
    llm = await llm_service.get_llm(request.llm_id)
    if llm is None:
        raise LookupError("LLM not found.")

    async def publish(payload: dict[str, Any]) -> None:
        await on_event(InferenceEvent.model_validate(payload))

    trace_request = request.model_dump(mode="json")
    if not request.retain_image_preview:
        from .image_trace import compact_trace_images

        trace_request = await asyncio.to_thread(compact_trace_images, trace_request, retain_preview=False)
    capture = TextCallCapture(request=trace_request, publish=publish)
    origin = request.embedded_origin
    if isinstance(origin, EmbeddedDeepInference):
        if (request.deep_session_id != origin.session_id or request.agent_run_id != origin.run_id
                or request.task_id is not None or request.conversation_round_id is not None or request.process_run_id is not None):
            raise ValueError("Deep inference lineage does not match the admitted submission.")
    capture.embedded_origin = origin
    token = text_call_capture.set(capture)
    result = AIResult(prompt=request.prompt, system_prompt=request.system_prompt)
    sdk_response: object = None
    protocol = request.protocol
    codec = runtime_binary(RuntimeFeature.DURABLE_PROTOCOL_CODEC) if protocol != "compact" else None
    admitted_response_codec = (
        runtime_binary(RuntimeFeature.RESPONSES_CODEC)
        if request.rust_transport and not request.sdk_request and request.protocol == "responses"
        and request.body.get("stream") is True
        else None
    )
    admitted_chat_codec = runtime_binary(RuntimeFeature.NATIVE_TURN) if request.rust_chat_stream else None
    transport = _ProtocolTransport(
        request, llm, capture, native_responses=admitted_response_codec is not None,
        native_chat=request.rust_chat_stream or request.rust_structured_turn,
    )
    classify_failure: Callable[[Exception], bool] = provider_failure_allows_fallback
    try:
        await release_db_transaction()
        if request.rust_chat_stream:
            if (admitted_chat_codec is None or request.protocol != "chat" or request.sdk_request
                    or request.body.get("stream") is not True):
                raise RuntimeError("The admitted Rust Chat stream is unavailable.")
            if not request.rust_transport:
                from .rust_chat import uses_configured_chat_gateway, uses_configured_voice_chat_gateway

                gateway_context = isinstance(origin, EmbeddedTaskInference) or (
                    isinstance(origin, EmbeddedRoundInference) and not origin.audio and request.round_attachments is None
                )
                voice_context = (isinstance(origin, EmbeddedRoundInference) and origin.audio
                                 and request.purpose == origin.purpose and request.llm_id == origin.model_id
                                 and request.profile_fallback_resolved and not request.allow_profile_fallback
                                 and request.round_attachments is None and (
                                     request.profile_fallback is None or (request.profile_fallback.from_llm_id is None
                                                                         and request.profile_fallback.reason is None)
                                 ))
                if not (gateway_context and uses_configured_chat_gateway(llm, admitted_chat_codec)
                        or voice_context and uses_configured_voice_chat_gateway(llm, admitted_chat_codec)):
                    raise RuntimeError("The admitted Chat gateway transport is unavailable.")
        if request.rust_structured_turn:
            scoped_codec = runtime_binary(RuntimeFeature.SCOPED_STRUCTURED_OUTPUT)
            if (scoped_codec is None or request.protocol == "compact" or request.sdk_request
                    or request.rust_chat_stream or request.body.get("stream") is not True):
                raise RuntimeError("The admitted Rust structured exchange is unavailable.")
            with _fence_native_fragments(result):
                reply = await _run_native_stream(
                    scoped_codec, transport, result, gateway=True,
                    chat_thinking_tags=(request.structured_thinking_tags or ("<think>", "</think>"))
                    if request.protocol == "chat" else None,
                    chat_progressive_tools=request.protocol == "chat",
                    responses_structured=request.protocol == "responses",
                )
            result.metadata["structured_reply"] = reply
        elif protocol == "compact":
            # Compaction returns opaque continuation data, not a model turn.
            await _run_completion(transport, result)
        elif codec is not None and not request.body.get("stream"):
            await _run_completion(transport, result, codec=codec)
        elif binary := codec or admitted_chat_codec or admitted_response_codec:
            await _run_native_stream(
                binary, transport, result,
                gateway=codec is not None and not request.rust_chat_stream,
                chat_thinking_tags=request.native_chat_thinking_tags if request.rust_chat_stream else None,
            )
        else:
            from .legacy_protocol_decoder import decode_protocol
            from .profile_fallback import provider_failure_allows_fallback as classify_legacy_failure

            classify_failure = classify_legacy_failure
            sdk_response = await decode_protocol(transport, protocol, model_name=llm.llm_name,
                                                 stream=bool(request.body.get("stream")), capture=capture,
                                                 result=result, publish=publish)
    except BaseException as exc:
        if not isinstance(exc, NativeTurnStreamError):
            exc = transport.failure or exc
        result.success = False
        result.metadata.update(error=str(exc) or type(exc).__name__, error_type=type(exc).__name__)
        if isinstance(exc, BudgetUnavailable):
            result.metadata["inference_budget"] = exc.detail()
        if isinstance(exc, Exception) and classify_failure(exc):
            # SDK wrappers retain typed causes only in-process. Preserve the
            # availability classification before the durable JSON boundary.
            result.metadata["provider_unavailable"] = True
        if isinstance(exc, ProviderAuthenticationError):
            result.metadata["error_status"] = exc.status_code
        if isinstance(exc, ProviderHTTPError):
            result.metadata.update(model_http_error=True, error_status=exc.status_code, error_model_name=exc.model_name)
        if isinstance(exc, asyncio.CancelledError):
            raise
        if isinstance(exc, (KeyboardInterrupt, SystemExit)):
            raise
    finally:
        try:
            if capture.results:
                metadata = dict(result.metadata)
                result = AIResult.model_validate(capture.results[-1])
                result.metadata.update(metadata)
            elif capture.call_id is not None:
                events = await persist_events(capture.call_id, [{"kind": "result", "result": result.model_dump(mode="json")}])
                result = AIResult.model_validate(events[0]["result"])
                await publish(events[0])
        finally:
            text_call_capture.reset(token)
    if sdk_response is not None:
        result.metadata["sdk_response"] = sdk_response
    return result


async def _generation_completed(attempt_id: UUID | None) -> bool:
    if attempt_id is None:
        return False
    statuses = set(await get_db().scalars(select(LLMCall.status).where(
        LLMCall.inference_attempt_id == attempt_id,
    ).execution_options(include_historized=True)))
    # Pre-generation rejections can precede the one successful provider response.
    return "completed" in statuses and "running" not in statuses


def _raise_failure(result: AIResult | None) -> None:
    metadata = result.metadata if result is not None else {}
    message = str(metadata.get("error", "The inference was interrupted."))
    kind = metadata.get("error_type")
    if kind == "NativeTurnStreamError":
        raise NativeTurnStreamError(message)
    if kind == "BudgetUnavailable":
        raise BudgetUnavailable([], detail=as_dict(metadata.get("inference_budget")))
    if kind == "MailSubscriptionAccessError":
        raise MailSubscriptionAccessError(message)
    if kind == "SubscriptionAccessError":
        raise SubscriptionAccessError(message)
    if kind == "ProviderAuthenticationError":
        raise ProviderAuthenticationError(message, status_code=int(metadata.get("error_status", 401)))
    if kind in {"ModelHTTPError", "ProviderHTTPError"} or metadata.get("model_http_error") is True:
        raise ProviderHTTPError(status_code=int(metadata.get("error_status", 500)),
            model_name=str(metadata.get("error_model_name", "")), body=message)
    if kind in {"TimeoutException", "ReadTimeout", "ConnectTimeout", "PoolTimeout", "WriteTimeout", "APITimeoutError"}:
        raise httpx.TimeoutException(message)
    if kind in {"TransportError", "ReadError", "ConnectError", "RemoteProtocolError", "APIConnectionError"}:
        raise httpx.TransportError(message)
    if metadata.get("provider_unavailable") is True:
        raise ProviderUnavailableError(message)
    if kind == "LookupError":
        raise LookupError(message)
    if kind == "EmbeddedRequestLimitExceeded":
        raise EmbeddedRequestLimitExceeded(message)
    if kind == "ChildWaitRequested":
        raise ChildWaitRequested(message)
    if kind == "ToolAuthorizationPending":
        raise ToolAuthorizationPending(message)
    if kind == "ConsoleReceiptRequired":
        raise ConsoleReceiptRequired(message)
    if kind in {"ValueError", "TypeError"}:
        raise ValueError(message)
    raise RuntimeError(message)


async def run_structured_turn(
    request: ProtocolInferenceRequest, *, on_message: Callable[[AIMessage], None] | None = None,
) -> dict[str, Any]:
    """Persist only the physical exchange of a caller-owned output loop."""
    origin = current_media_inference_origin(request.purpose)
    deep_session_id = current_deep_session()
    request = request.model_copy(update={"deep_session_id": deep_session_id, "rust_structured_turn": True})
    if origin is not None:
        lineage = bind_embedded_call(
            origin, task_id=request.task_id, task_attempt_id=request.task_attempt_id, agent_id=request.agent_id,
            agent_run_id=request.agent_run_id, conversation_round_id=request.conversation_round_id,
            process_run_id=request.process_run_id, deep_session_id=deep_session_id,
        )
        request = request.model_copy(update={
            "embedded_origin": origin, "agent_id": origin.agent_id, "agent_run_id": origin.run_id,
            "task_id": lineage.task_id, "task_attempt_id": lineage.task_attempt_id,
            "conversation_round_id": lineage.round_id, "deep_session_id": lineage.deep_session_id,
            "correlation_ref": origin.correlation_ref,
        })
    async with execution.completed_inference(request, on_message=on_message) as (_, result):
        if not result.success:
            _raise_failure(result)
        reply = result.metadata.get("structured_reply")
        if not isinstance(reply, dict):
            raise RuntimeError("The durable Rust structured exchange has no model reply.")
        return as_dict(reply)


async def read_task_protocol_rejection(
    key: UUID, origin: EmbeddedTaskInference, allowed_statuses: tuple[int, ...],
    *, model: tuple[int, str] | None = None, route: ProfileFallbackRoute | None = None,
) -> TaskProtocolRejection | None:
    """Prove a single, owned Responses rejection before any stream opened."""
    try:
        saved = await execution.read(key)
    except LookupError:
        return None
    request = saved.request
    model_id, model_code = model or (origin.model_id, origin.model_code)
    if model is not None and (
        model_id == origin.model_id or route is None or route.from_llm_id != origin.model_id or not route.reason
    ):
        return None
    if (saved.status != "failed" or saved.replay_of_id is not None or len(saved.attempts) != 1
            or not isinstance(request, ProtocolInferenceRequest)
            or request.protocol != "responses" or not request.rust_transport or request.sdk_request
            or request.embedded_origin != origin or request.llm_id != model_id
            or (model is not None and request.profile_fallback != route)
            or request.agent_id != origin.agent_id or request.agent_run_id != origin.run_id
            or request.task_id != origin.task_id or request.task_attempt_id != origin.attempt_id
            or request.purpose != origin.purpose or request.body.get("model") != model_code
            or request.allow_profile_fallback or not request.profile_fallback_resolved
            or request.body.get("stream") is not True):
        return None
    [attempt] = saved.attempts
    result = attempt.result
    if (attempt.status != "failed" or len(attempt.call_ids) != 1 or result is None
            or result.success or result.messages or result.result or result.metadata.get("model_http_error") is not True):
        return None
    status, frames, _ = await inference_reader.wire(key, attempt.id, 0)
    if status != "failed" or len(frames) != 2:
        return None
    [(_, headers), (_, body)] = frames
    code = headers.get("status")
    if (headers.get("phase") != "headers" or headers.get("stream") is not False or body.get("phase") != "body"
            or not isinstance(code, int) or isinstance(code, bool) or code not in allowed_statuses
            or result.metadata.get("error_status") != code):
        return None
    return TaskProtocolRejection(code, attempt.call_ids[0], saved.cost, result)


async def read_completed_protocol_stream(
    key: UUID, request: ProtocolInferenceRequest,
) -> tuple[AIResult, AsyncGenerator[bytes, None]]:
    """Reopen the retained stream of one exact successful request, without submitting work."""
    snapshot = await execution.read(key)
    if (snapshot.request != request or snapshot.replay_of_id is not None
            or snapshot.status != "completed" or len(snapshot.attempts) != 1
            or request.body.get("stream") is not True):
        raise RuntimeError("The saved protocol inference does not match the completed request.")
    attempt = snapshot.attempts[0]
    result = attempt.result
    if (attempt.status != "completed" or result is None or not result.success or len(attempt.call_ids) != 1
            or result.metadata.get("llm_call_id") != str(attempt.call_ids[0])
            or not await execution.transaction(lambda: _generation_completed(attempt.id))):
        raise RuntimeError("The saved protocol inference has no single confirmed provider call.")

    async def chunks() -> AsyncGenerator[bytes, None]:
        cursor = 0
        has_headers = False
        has_data = False
        while True:
            _, batch, _ = await inference_reader.wire(key, attempt.id, cursor)
            if not batch:
                break
            for cursor, item in batch:
                if not has_headers:
                    status = item.get("status")
                    if (item.get("phase") != "headers" or item.get("stream") is not True
                            or not isinstance(status, int) or not 200 <= status < 300):
                        raise RuntimeError("The saved protocol stream has no successful headers.")
                    has_headers = True
                    continue
                data = item.get("data")
                if item.get("phase") != "chunk" or not isinstance(data, str):
                    raise RuntimeError("The saved protocol stream contains an invalid frame.")
                has_data = True
                yield base64.b64decode(data, validate=True)
        if not has_data:
            raise RuntimeError("The saved protocol stream is unavailable.")

    return result, chunks()


async def protocol_response(
    request: ProtocolInferenceRequest, *, inference_id: UUID | None = None,
) -> JSONResponse | StreamingResponse:
    key = inference_id or uuid4()
    attempt_id: UUID | None = None
    completed = False
    terminal_received = False

    async def cleanup() -> None:
        with anyio.CancelScope(shield=True):
            with suppress(LookupError, ValueError):
                if not completed:
                    snapshot = await execution.read(key)
                    if snapshot.status not in inference_store.TERMINAL_ATTEMPTS:
                        # SDKs close after their terminal frame. If generation is
                        # already committed, wait for the journal writer instead
                        # of turning its successful response into a stop command.
                        if not terminal_received and not await execution.transaction(lambda: _generation_completed(attempt_id)):
                            await execution.command(key, "stop", uuid4())
                        async for _ in execution.events(key):
                            pass
                costs = await execution.transaction(lambda: inference_store.execution_costs(key))
                for call_id, cost in costs.items():
                    record_persisted_call_cost(call_id, cost)

    async def wire_events() -> AsyncGenerator[dict[str, Any]]:
        from . import inference_notifications as notifications

        assert attempt_id is not None
        selected_attempt = attempt_id
        cursor = 0

        with notifications.subscribe("wire", key) as changed:
            while True:
                changed.clear()
                status, batch, result = await inference_reader.wire(key, selected_attempt, cursor)
                for cursor, payload in batch:
                    yield payload
                if status in inference_store.TERMINAL_ATTEMPTS and not batch:
                    if result is None or not result.success:
                        _raise_failure(result)
                    return
                if not batch:
                    await notifications.wait(changed)

    stream = wire_events()
    try:
        await execution.submit(request, inference_id=key)
        attempt_id = (await execution.read(key)).attempts[-1].id
        headers = await anext(stream)
        if headers["phase"] != "headers":
            raise RuntimeError("Missing durable protocol response headers.")
        response_headers = {**headers["headers"], "X-Galaris-Inference-Id": str(key)}
        if not headers["stream"]:
            body = await anext(stream)
            # HTTP error envelopes keep their original status and body.
            with suppress(RuntimeError):
                async for _ in stream:
                    pass
            completed = True
            return JSONResponse(json.loads(base64.b64decode(body["data"])), status_code=headers["status"],
                                headers=response_headers)

        async def relay() -> AsyncIterator[bytes]:
            nonlocal completed, terminal_received
            terminal_tail = b""
            try:
                async for item in stream:
                    if item["phase"] == "chunk":
                        chunk = base64.b64decode(item["data"])
                        if request.protocol == "chat" and not terminal_received:
                            # The SDK can close its journal subscription after
                            # [DONE], before physical trace finalization commits.
                            # Keep a bounded suffix for markers split by batching.
                            data = terminal_tail + chunk
                            terminal_received = re.search(
                                rb"(?:^|\n)data:[ \t]*\[DONE\]\r?\n\r?\n", data,
                            ) is not None
                            terminal_tail = data[-64:]
                        yield chunk
                completed = True
            finally:
                await stream.aclose()
                await cleanup()

        return StreamingResponse(relay(), status_code=headers["status"], headers=response_headers)
    except BaseException:
        await stream.aclose()
        await cleanup()
        raise
    finally:
        if completed:
            await cleanup()


async def _previous_fallback_reason(
    origin: EmbeddedInferenceOrigin, *, profile_id: int, secondary_id: int,
) -> str | None:
    # The SDK may reissue the request after a stream failure. Use the durable
    # failure classification without replacing fragments on the original stream.
    failure = LLMInferenceAttempt.result["metadata"]
    row = (await get_db().execute(select(
        LLMCall.fallback_reason, failure["error"].astext,
    ).outerjoin(LLMInferenceAttempt, LLMInferenceAttempt.id == LLMCall.inference_attempt_id).where(
        LLMCall.agent_id == origin.agent_id,
        LLMCall.agent_run_id == origin.run_id,
        LLMCall.correlation_ref == origin.correlation_ref,
        LLMCall.purpose == origin.purpose,
        LLMCall.fallback_profile_id == profile_id,
        or_(
            and_(LLMCall.fallback_from_llm_id == origin.model_id, LLMCall.llm_id == secondary_id,
                 LLMCall.fallback_reason.is_not(None)),
            and_(LLMCall.llm_id == origin.model_id, LLMCall.stream.is_(True), LLMCall.status == "error",
                 failure["provider_unavailable"].as_boolean().is_(True)),
        ),
    ).order_by(LLMCall.started_at.desc()).limit(1).execution_options(include_historized=True))).one_or_none()
    if row is None:
        return None
    recorded_reason, error = row
    return recorded_reason or profile_fallback_reason(ProviderUnavailableError(error or "Provider stream interrupted."))


async def _fallback_response(
    request: ProtocolInferenceRequest, fallback: tuple[int, LLM, ReasoningEffort | None], reason: str,
) -> JSONResponse | StreamingResponse:
    profile_id, secondary, effort = fallback
    route = ProfileFallbackRoute(profile_id=profile_id, from_llm_id=request.llm_id, reason=reason)
    from .rust_chat import rust_protocol_transport_available, uses_native_chat_profile

    native_profile = uses_native_chat_profile(secondary)
    native_chat = request.protocol == "chat" and native_profile
    rust_transport = native_chat or (
        not native_profile and request.rust_transport
        and rust_protocol_transport_available(secondary, protocol=request.protocol)
    )
    with fallback_route_scope(route):
        return await protocol_response(request.model_copy(update={
            "llm_id": secondary.id, "reasoning_effort": effort, "profile_fallback": route,
            "rust_transport": rust_transport,
            "rust_chat_stream": native_chat and not request.sdk_request and request.body.get("stream") is True,
            "rust_chat_gateway": native_chat and not request.sdk_request,
        }, deep=True))


async def _request(
    body: dict[str, Any], *, protocol: Literal["chat", "responses", "compact"],
    task_id: UUID | None, agent_id: int | None = None, agent_run_id: UUID | None = None,
    task_attempt_id: UUID | None = None,
    conversation_round_id: UUID | None = None, process_run_id: UUID | None = None,
    purpose: str | None = None, llm_override: LLM | None = None, model_code: str | None = None,
    route_executor_model: bool = True, managed_runtime_request: bool = False,
    reasoning_effort: ReasoningEffort | None = None, force_reasoning_effort: bool = False,
    sdk_request: bool = False, unwrap_deferred_tools: bool = False,
    request_timeout: dict[str, float | None] | None = None,
    retain_image_preview: bool = True,
    preserve_message_history: bool = False,
    profile_model: bool = False,
    embedded_origin: EmbeddedInferenceOrigin | None = None, correlation_ref: str | None = None,
) -> JSONResponse | StreamingResponse:
    deep_session_id = current_deep_session()
    media_origin = current_media_inference_origin(purpose)
    if media_origin is not None:
        if embedded_origin is not None and embedded_origin != media_origin:
            raise PermissionError("The specialist call belongs to a different embedded attempt.")
        lineage = bind_embedded_call(
            media_origin, task_id=task_id, task_attempt_id=task_attempt_id, agent_id=agent_id, agent_run_id=agent_run_id,
            conversation_round_id=conversation_round_id, process_run_id=process_run_id, deep_session_id=deep_session_id,
        )
        embedded_origin = media_origin
        agent_id, agent_run_id = media_origin.agent_id, media_origin.run_id
        task_id, task_attempt_id = lineage.task_id, lineage.task_attempt_id
        conversation_round_id, deep_session_id = lineage.round_id, lineage.deep_session_id
        correlation_ref = media_origin.correlation_ref
        route_executor_model = False
    await proxy_service.require_managed_runtime_context(managed_runtime_request, task_id)
    async def resolve() -> tuple[LLM, ReasoningEffort | None]:
        if profile_model:
            selection = await resolve_profile_model(body.get("model"), "chat")
            task_llm = await proxy_service.resolve_task_executor_llm(task_id) if task_id else None
            if ((llm_override is not None and llm_override.id != selection.llm.id)
                    or (model_code is not None and model_code != selection.selector)
                    or (task_llm is not None and task_llm.id != selection.llm.id)):
                raise ValueError(await profile_error("profile_selector_conflict", model=selection.selector))
            policy = await proxy_service.resolve_task_reasoning_effort(task_id, agent_run_id)
            effort = (reasoning_effort if force_reasoning_effort and reasoning_effort is not None
                      else policy.effort if policy.resolved else selection.reasoning_effort)
            return selection.llm, effort
        task_llm = (await proxy_service.resolve_task_executor_llm(task_id)
                    if route_executor_model and llm_override is None and model_code is None else None)
        llm = llm_override or task_llm or await proxy_service.resolve_proxy_llm(
            model_code or body.get("model"), agent_id=agent_id,
        )
        policy = (await proxy_service.resolve_task_reasoning_effort(task_id, agent_run_id)
                  if route_executor_model else proxy_service.TaskReasoningPolicy(resolved=False))
        effort = (reasoning_effort if force_reasoning_effort and reasoning_effort is not None
                  else policy.effort if policy.resolved else reasoning_effort)
        return llm, effort

    llm, effort = await execution.transaction(resolve)
    from .message_cleanup import clean_request_messages
    from .rust_chat import rust_protocol_transport_available, uses_native_chat_profile

    native_profile = uses_native_chat_profile(llm)
    native_chat = protocol == "chat" and native_profile
    rust_transport = native_chat
    rust_conversation = (purpose == LLMCallPurpose.CONVERSATION_TEXT and conversation_round_id is not None
                         and current_conversation_rust_transport())
    rust_planner = task_id is not None and purpose in (
        LLMCallPurpose.AGENT_PLANNING, LLMCallPurpose.AGENT_PLANNING_RECOVERY, LLMCallPurpose.AGENT_SYNTHESIS,
    )
    if not native_profile and sdk_request and not managed_runtime_request and protocol != "compact" and (rust_conversation or rust_planner):
        rust_transport = rust_protocol_transport_available(llm, protocol=protocol)

    async def send(payload: dict[str, Any]) -> JSONResponse | StreamingResponse:
        if protocol == "chat":
            raw_messages = payload.get("messages")
            if not preserve_message_history:
                raw_messages = clean_request_messages(raw_messages)
            messages = [as_dict(message) for message in as_list(raw_messages) if isinstance(message, dict)]
        else:
            messages = proxy_service.responses_request_messages(payload)
        prompt, system_prompt = extract_prompts(messages)
        request = ProtocolInferenceRequest(
            llm_id=llm.id, task_id=task_id, agent_id=agent_id, agent_run_id=agent_run_id,
            task_attempt_id=task_attempt_id,
            embedded_origin=embedded_origin,
            deep_session_id=deep_session_id,
            conversation_round_id=conversation_round_id, process_run_id=process_run_id,
            prompt=prompt, system_prompt=system_prompt, purpose=purpose or "",
            reasoning_effort=effort, body=payload, protocol=protocol,
            sdk_request=sdk_request, managed_runtime_request=managed_runtime_request,
            rust_transport=rust_transport,
            rust_chat_stream=native_chat and not sdk_request and payload.get("stream") is True,
            rust_chat_gateway=native_chat and not sdk_request,
            force_reasoning_effort=force_reasoning_effort, unwrap_deferred_tools=unwrap_deferred_tools,
            retain_image_preview=retain_image_preview,
            preserve_message_history=preserve_message_history,
            request_timeout=request_timeout,
            correlation_ref=str(payload.get("model")) if profile_model else correlation_ref,
            profile_fallback=profile_fallback_route.get(),
        )
        # SDK model wrappers own failover once they have an explicit route.
        # Raw gateways can retry before publishing response headers; they must
        # never splice another provider into an already published wire stream.
        fallback = None
        if protocol != "compact" and request.profile_fallback is None and not profile_model:
            origin = request.embedded_origin
            model_field = None
            if isinstance(origin, EmbeddedTaskInference) and purpose == origin.purpose:
                if origin.executor_profile_effort == "high":
                    model_field = model_usages.EXECUTOR_HIGH
                elif origin.executor_profile_effort == "standard":
                    model_field = model_usages.EXECUTOR
            fallback = await execution.transaction(lambda: llm_service.get_agent_fallback_model(
                agent_id, llm.id, model_field=model_field, purpose=purpose,
            ))
            if fallback is not None:
                request.profile_fallback = ProfileFallbackRoute(profile_id=fallback[0])
                if origin is not None and purpose == origin.purpose:
                    profile_id, secondary, _ = fallback
                    previous_reason = await execution.transaction(lambda: _previous_fallback_reason(
                        origin, profile_id=profile_id, secondary_id=secondary.id,
                    ))
                    if previous_reason is not None:
                        return await _fallback_response(request, fallback, previous_reason)
        failure: Exception | None = None
        allow_subscription_fallback = fallback is not None and allows_automatic_subscription_fallback(fallback[1])
        try:
            response = await protocol_response(request)
            if isinstance(response, JSONResponse) and response.status_code >= 400:
                failure = ProviderHTTPError(response.status_code, llm.llm_name, json.loads(bytes(response.body)))
                if fallback is None or not provider_failure_allows_fallback(failure):
                    return response
            else:
                return response
        except Exception as exc:
            if fallback is None or not provider_failure_allows_fallback(
                exc, allow_subscription_fallback=allow_subscription_fallback,
            ):
                raise
            failure = exc
        assert fallback is not None and failure is not None
        return await _fallback_response(request, fallback, profile_fallback_reason(failure))

    from .document_input import has_documents, route_documents

    if protocol == "chat" and has_documents(body):
        return await route_documents(body, llm, send)
    if protocol == "responses":
        from .document_responses import has_response_documents, route_response_documents

        if has_response_documents(body):
            return await route_response_documents(body, llm, send)
    return await send(body)


async def proxy_chat_completion(body: dict[str, Any], **options: Any) -> JSONResponse | StreamingResponse:
    return await _request(body, protocol="chat", **options)


async def proxy_responses(
    body: dict[str, Any], *, operation: Literal["create", "compact"] = "create", **options: Any,
) -> JSONResponse | StreamingResponse:
    return await _request(body, protocol="compact" if operation == "compact" else "responses", **options)
