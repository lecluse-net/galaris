"""Durable protocol requests; SDK and harness loops remain with their callers."""

from __future__ import annotations

import asyncio
import base64
import json
import re
from collections.abc import AsyncGenerator, AsyncIterator, Awaitable, Callable
from contextlib import suppress
from typing import Any, Literal
from uuid import UUID, uuid4

import anyio
import httpx
import httpx2
from fastapi.responses import JSONResponse, StreamingResponse
from openai import AsyncOpenAI
from pydantic_ai.messages import ModelMessagesTypeAdapter
from pydantic_ai.exceptions import ModelHTTPError
from pydantic_ai.models import ModelRequestParameters
from pydantic_ai.models.openai import OpenAIChatModel, OpenAIResponsesModel
from pydantic_ai.providers.openai import OpenAIProvider
from sqlalchemy import and_, or_, select

from app.agent.contracts import AIResult, ChildWaitRequested, ConsoleReceiptRequired, ToolAuthorizationPending
from core.database import get_db, release_db_transaction
from core.util import as_dict, as_list
from . import inference_execution as execution, inference_store, llm_service, model_usages, proxy_service
from .accounting_scope import record_persisted_call_cost
from .call_capture import TextCallCapture, text_call_capture
from .budget import BudgetUnavailable
from .contracts import InferenceEvent, ProtocolInferenceRequest
from .embedded_runtime import (
    EmbeddedDeepInference, EmbeddedInferenceOrigin, EmbeddedRequestLimitExceeded, EmbeddedWorkInference, bind_embedded_call,
    current_media_inference_origin,
)
from .correlation import current_deep_session
from .models import LLMCall, LLMCallEvent, LLMInferenceAttempt
from .provider_models import LLM
from .subscription_policy import (
    MailSubscriptionAccessError, SubscriptionAccessError, allows_automatic_subscription_fallback,
)
from .provider_facade import ProviderAuthenticationError, ProviderUnavailableError, ReasoningEffort
from .profile_gateway import profile_error, resolve_profile_model
from .text_inference import RecordedTextModel, persist_events, message_for_part
from .trace import extract_prompts
from .profile_fallback import (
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
        # successive anext calls between work_items would break transport deadlines.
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
        close = getattr(self.response.body_iterator, "aclose", None)
        if close is not None:
            await close()


class _ProtocolTransport(httpx2.AsyncBaseTransport):
    def __init__(self, request: ProtocolInferenceRequest, llm: LLM, capture: TextCallCapture) -> None:
        self.request = request
        self.llm = llm
        self.capture = capture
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
        options: dict[str, Any] = dict(
            llm_override=self.llm, work_id=source.work_id, agent_id=source.agent_id,
            work_attempt_id=source.work_attempt_id,
            agent_run_id=source.agent_run_id, conversation_round_id=source.conversation_round_id,
            process_run_id=source.process_run_id, purpose=source.purpose or None,
            reasoning_effort=source.reasoning_effort,
            force_reasoning_effort=source.force_reasoning_effort,
            route_executor_model=False, sdk_request=source.sdk_request,
            managed_runtime_request=source.managed_runtime_request,
            request_timeout=source.request_timeout,
        )
        body = source.model_copy(deep=True).body
        if source.protocol == "chat":
            response = await proxy_service.proxy_chat_completion(
                body, unwrap_deferred_tools=source.unwrap_deferred_tools,
                preserve_message_history=source.preserve_message_history,
                retain_image_preview=source.retain_image_preview, **options,
            )
        else:
            response = await proxy_service.proxy_responses(
                body, operation="compact" if source.protocol == "compact" else "create", **options,
            )
        await _wire(self.capture, {
            "phase": "headers", "status": response.status_code,
            "headers": dict(response.headers), "stream": isinstance(response, StreamingResponse),
        })
        if isinstance(response, StreamingResponse):
            return httpx2.Response(response.status_code, headers=dict(response.headers),
                                   stream=_WireStream(response, self.capture), request=request)
        content = bytes(response.body)
        await _wire(self.capture, {"phase": "body", "data": base64.b64encode(content).decode()})
        return httpx2.Response(response.status_code, headers=dict(response.headers), content=content,
                               request=request)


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
                or request.work_id is not None or request.conversation_round_id is not None or request.process_run_id is not None):
            raise ValueError("Deep inference lineage does not match the admitted submission.")
    capture.embedded_origin = origin
    token = text_call_capture.set(capture)
    result = AIResult(prompt=request.prompt, system_prompt=request.system_prompt)
    native = None
    transport = _ProtocolTransport(request, llm, capture)
    try:
        await release_db_transaction()
        client = httpx2.AsyncClient(transport=transport)
        async with AsyncOpenAI(api_key="internal", base_url="http://inference.invalid",
                              http_client=client, max_retries=0) as sdk:
            provider = OpenAIProvider(openai_client=sdk)
            model = (OpenAIChatModel(llm.llm_name, provider=provider) if request.protocol == "chat"
                     else OpenAIResponsesModel(llm.llm_name, provider=provider))
            if request.protocol == "compact":
                # Compaction is a protocol operation with an opaque state, not token generation.
                compact = await client.post("http://inference.invalid/responses/compact", json={})
                result.success = compact.is_success
                result.result = compact.text
            elif request.body.get("stream"):
                native = await RecordedTextModel(model, capture).request([], None, ModelRequestParameters())
            else:
                native = await model.request([], None, ModelRequestParameters())
                assert capture.call_id is not None
                for index, part in enumerate(native.parts):
                    message = message_for_part(capture.call_id, index, part)
                    if message is not None:
                        result.add_message(message)
                        events = await persist_events(capture.call_id, [{
                            "kind": "message", "message": message.model_dump(mode="json"),
                        }])
                        await publish(events[0])
    except BaseException as exc:
        exc = transport.failure or exc
        result.success = False
        result.metadata.update(error=str(exc) or type(exc).__name__, error_type=type(exc).__name__)
        if isinstance(exc, BudgetUnavailable):
            result.metadata["inference_budget"] = exc.detail()
        if isinstance(exc, Exception) and provider_failure_allows_fallback(exc):
            # SDK wrappers retain typed causes only in-process. Preserve the
            # availability classification before the durable JSON boundary.
            result.metadata["provider_unavailable"] = True
        if isinstance(exc, ProviderAuthenticationError):
            result.metadata["error_status"] = exc.status_code
        if isinstance(exc, ModelHTTPError):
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
    if native is not None:
        result.metadata["sdk_response"] = ModelMessagesTypeAdapter.dump_python([native], mode="json")
    return result


async def _read_wire(attempt_id: UUID, cursor: int) -> list[tuple[int, dict[str, Any]]]:
    rows = await get_db().scalars(select(LLMCallEvent).join(LLMCall).where(
        LLMCall.inference_attempt_id == attempt_id,
        LLMCallEvent.inference_sequence > cursor,
        LLMCallEvent.payload["kind"].astext == "wire",
    ).order_by(LLMCallEvent.inference_sequence).limit(500).execution_options(include_historized=True))
    return [(row.inference_sequence or 0, row.payload["wire"]) for row in rows]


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
    if kind == "BudgetUnavailable":
        raise BudgetUnavailable([], detail=as_dict(metadata.get("inference_budget")))
    if kind == "MailSubscriptionAccessError":
        raise MailSubscriptionAccessError(message)
    if kind == "SubscriptionAccessError":
        raise SubscriptionAccessError(message)
    if kind == "ProviderAuthenticationError":
        raise ProviderAuthenticationError(message, status_code=int(metadata.get("error_status", 401)))
    if kind == "ModelHTTPError" or metadata.get("model_http_error") is True:
        raise ModelHTTPError(status_code=int(metadata.get("error_status", 500)),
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


async def protocol_response(request: ProtocolInferenceRequest) -> JSONResponse | StreamingResponse:
    key = uuid4()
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
                _, costs = await execution.transaction(lambda: inference_store.execution_details(key))
                for call_id, cost in costs.items():
                    record_persisted_call_cost(call_id, cost)

    async def wire_events() -> AsyncGenerator[dict[str, Any]]:
        from . import inference_notifications as notifications

        assert attempt_id is not None
        selected_attempt = attempt_id
        cursor = 0

        async def read_batch() -> tuple[str, list[tuple[int, dict[str, Any]]]]:
            status = await inference_store.read_attempt_status(key, selected_attempt)
            return status, await _read_wire(selected_attempt, cursor)

        with notifications.subscribe("wire", key) as changed:
            while True:
                changed.clear()
                status, batch = await execution.transaction(read_batch)
                for cursor, payload in batch:
                    yield payload
                if status in inference_store.TERMINAL_ATTEMPTS and not batch:
                    snapshot = await execution.read(key)
                    attempt = next(item for item in snapshot.attempts if item.id == selected_attempt)
                    if attempt.result is None or not attempt.result.success:
                        _raise_failure(attempt.result)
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
    with fallback_route_scope(route):
        return await protocol_response(request.model_copy(update={
            "llm_id": secondary.id, "reasoning_effort": effort, "profile_fallback": route,
        }, deep=True))


async def _request(
    body: dict[str, Any], *, protocol: Literal["chat", "responses", "compact"],
    work_id: UUID | None, agent_id: int | None = None, agent_run_id: UUID | None = None,
    work_attempt_id: UUID | None = None,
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
            media_origin, work_id=work_id, work_attempt_id=work_attempt_id, agent_id=agent_id, agent_run_id=agent_run_id,
            conversation_round_id=conversation_round_id, process_run_id=process_run_id, deep_session_id=deep_session_id,
        )
        embedded_origin = media_origin
        agent_id, agent_run_id = media_origin.agent_id, media_origin.run_id
        work_id, work_attempt_id = lineage.work_id, lineage.work_attempt_id
        conversation_round_id, deep_session_id = lineage.round_id, lineage.deep_session_id
        correlation_ref = media_origin.correlation_ref
        route_executor_model = False
    await proxy_service.require_managed_runtime_context(managed_runtime_request, work_id)
    async def resolve() -> tuple[LLM, ReasoningEffort | None]:
        if profile_model:
            selection = await resolve_profile_model(body.get("model"), "chat")
            work_llm = await proxy_service.resolve_work_executor_llm(work_id) if work_id else None
            if ((llm_override is not None and llm_override.id != selection.llm.id)
                    or (model_code is not None and model_code != selection.selector)
                    or (work_llm is not None and work_llm.id != selection.llm.id)):
                raise ValueError(await profile_error("profile_selector_conflict", model=selection.selector))
            policy = await proxy_service.resolve_work_reasoning_effort(work_id, agent_run_id)
            effort = (reasoning_effort if force_reasoning_effort and reasoning_effort is not None
                      else policy.effort if policy.resolved else selection.reasoning_effort)
            return selection.llm, effort
        work_llm = (await proxy_service.resolve_work_executor_llm(work_id)
                    if route_executor_model and llm_override is None and model_code is None else None)
        llm = llm_override or work_llm or await proxy_service.resolve_proxy_llm(
            model_code or body.get("model"), agent_id=agent_id,
        )
        policy = (await proxy_service.resolve_work_reasoning_effort(work_id, agent_run_id)
                  if route_executor_model else proxy_service.WorkReasoningPolicy(resolved=False))
        effort = (reasoning_effort if force_reasoning_effort and reasoning_effort is not None
                  else policy.effort if policy.resolved else reasoning_effort)
        return llm, effort

    llm, effort = await execution.transaction(resolve)
    from .message_cleanup import clean_request_messages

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
            llm_id=llm.id, work_id=work_id, agent_id=agent_id, agent_run_id=agent_run_id,
            work_attempt_id=work_attempt_id,
            embedded_origin=embedded_origin,
            deep_session_id=deep_session_id,
            conversation_round_id=conversation_round_id, process_run_id=process_run_id,
            prompt=prompt, system_prompt=system_prompt, purpose=purpose or "",
            reasoning_effort=effort, body=payload, protocol=protocol,
            sdk_request=sdk_request, managed_runtime_request=managed_runtime_request,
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
            if isinstance(origin, EmbeddedWorkInference) and purpose == origin.purpose:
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
                failure = ModelHTTPError(response.status_code, llm.llm_name, json.loads(bytes(response.body)))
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
