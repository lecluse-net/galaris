"""Native inference transport behind the Galaris gateway."""

import asyncio
import json
from collections.abc import AsyncGenerator, AsyncIterator, Awaitable, Callable
from contextlib import aclosing
from pathlib import Path
from time import monotonic
from typing import Any, Literal, cast
from uuid import UUID

import httpx
from fastapi.responses import JSONResponse, StreamingResponse
from pydantic import BaseModel
from sqlalchemy import select

from app.agent import HarnessCheckpointError
from app.agent.contracts import AIMessage, AIResult
from core import settings
from core.database import get_db, release_db_transaction
from core.native_runtime import (
    RuntimeFeature, kill_native_process, runtime_binary, runtime_supports, stop_native_process,
)
from core.params import runtime_settings
from core.util import as_dict
from . import llm_service, proxy_service
from .call_capture import TextCallCapture, text_call_capture
from .call_deadline import LLMCallTimeoutError
from .contracts import RustReadReplay, RustTaskRead
from .embedded_runtime import EmbeddedTaskInference
from .inference_journal import persist_events, read_result
from .models import LLMCall
from .portable_responses import portable_responses_policy, responses_chat_fallback_policy
from .provider_catalog import get_provider_profile, resolve_provider_profile
from .provider_errors import ProviderHTTPError
from .provider_facade import (
    chat_transport_for, openai_protocol_base_url, responses_transport_for, supports_native_responses_upstream,
)
from .provider_models import LLM
from .resource_discovery import provider_connection, responses_policy_for_model
from .retention import call_trace_is_expired
from .trace import response_trace


class _NativeHead(BaseModel):
    status: int
    headers: dict[str, str]


class _NativeResponse(_NativeHead):
    body: str


def _transport_error(
    request: httpx.Request, message: str, turn_exit: asyncio.Task[int] | None,
) -> httpx.TransportError:
    if turn_exit is not None and turn_exit.done() and not turn_exit.cancelled():
        message = f"The Rust read-turn process exited during inference (status {turn_exit.result()})."
    return httpx.TransportError(message, request=request)


class _RustResponseStream(httpx.AsyncByteStream):
    def __init__(
        self, process: asyncio.subprocess.Process, request: httpx.Request, turn_exit: asyncio.Task[int] | None,
    ) -> None:
        self.process = process
        self.request = request
        self.turn_exit = turn_exit

    async def __aiter__(self) -> AsyncIterator[bytes]:
        reader = self.process.stdout
        assert reader is not None
        while chunk := await reader.read(8192):
            yield chunk
        if await self.process.wait() != 0:
            raise _transport_error(self.request, "The Rust HTTP client lost the upstream stream.", self.turn_exit)

    async def aclose(self) -> None:
        await stop_native_process(self.process)


class _RustChatTransport(httpx.AsyncBaseTransport):
    def __init__(
        self, binary: Path, *, protocol: bool = False, responses_codec: bool = False,
        turn_exit: asyncio.Task[int] | None = None,
        bridged_endpoint: httpx.URL | None = None,
    ) -> None:
        self.binary = binary
        self.command = "responses-http" if responses_codec else "protocol" if protocol else "chat"
        self.native_stream_events = not protocol and runtime_supports(binary, RuntimeFeature.CHAT_STREAM_EVENTS)
        self.turn_exit = turn_exit
        self.bridged_endpoint = bridged_endpoint

    async def handle_async_request(self, request: httpx.Request) -> httpx.Response:
        body = as_dict(json.loads(await request.aread()))
        frame: dict[str, Any] = {
            "url": str(request.url),
            "authorization": request.headers.get("authorization"),
            "body": body,
        }
        base = self.bridged_endpoint
        if base is not None:
            url = request.url
            responses_path = base.raw_path.rstrip(b"/") + b"/responses"
            if (request.method != "POST" or url.userinfo or url.query or url.fragment
                    or (url.scheme, url.host, url.port) != (base.scheme, base.host, base.port)
                    or url.raw_path not in {responses_path, responses_path + b"/compact"}):
                raise _transport_error(request, "The Responses bridge changed its admitted endpoint.", self.turn_exit)
            # HTTPX adds its default user-agent even for API key bridges. Only
            # authenticated requests need to forward custom account headers.
            if frame["authorization"] is not None:
                frame["bridge_headers"] = {
                    key: value for key, name in (
                        ("originator", "originator"), ("user_agent", "user-agent"),
                        ("chatgpt_account_id", "chatgpt-account-id"),
                    )
                    if (value := request.headers.get(name)) is not None
                }
        payload = json.dumps(frame).encode()
        if self.turn_exit is not None and self.turn_exit.done():
            raise _transport_error(request, "The Rust read turn is no longer active.", self.turn_exit)
        process = await asyncio.create_subprocess_exec(
            str(self.binary), self.command, stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL, env={},
        )
        if self.turn_exit is not None:
            def stop_with_turn(exit_task: asyncio.Task[int]) -> None:
                # The transport still owns reading, cleanup and accounting.
                if not exit_task.cancelled():
                    kill_native_process(process)

            if self.turn_exit.done():
                stop_with_turn(self.turn_exit)
            else:
                self.turn_exit.add_done_callback(stop_with_turn)
        if body.get("stream") is True:
            return await self._receive_headers(process, request, payload)
        try:
            stdout, _ = await process.communicate(payload)
        finally:
            await stop_native_process(process)
        if process.returncode != 0:
            raise _transport_error(request, "The Rust HTTP client failed.", self.turn_exit)
        try:
            response = _NativeResponse.model_validate_json(stdout)
        except ValueError:
            raise httpx.TransportError("The Rust HTTP client returned an invalid response.", request=request) from None
        return httpx.Response(response.status, headers=response.headers, content=response.body.encode())

    async def _receive_headers(
        self, process: asyncio.subprocess.Process, request: httpx.Request, payload: bytes,
    ) -> httpx.Response:
        writer, reader = process.stdin, process.stdout
        assert writer is not None and reader is not None
        handed_off = False
        try:
            writer.write(payload)
            await writer.drain()
            writer.close()
            head = _NativeHead.model_validate_json(await reader.readline())
            response = httpx.Response(
                head.status, headers=head.headers, stream=_RustResponseStream(process, request, self.turn_exit),
            )
            if not response.is_success:
                # Rust has already bounded the error body. Finish reading it while
                # this method still owns cancellation and subprocess cleanup.
                await response.aread()
            handed_off = True
            return response
        except (ValueError, BrokenPipeError, ConnectionResetError) as exc:
            raise _transport_error(
                request, "The Rust HTTP client did not return valid response headers.", self.turn_exit,
            ) from exc
        finally:
            if not handed_off:
                await stop_native_process(process)


def uses_native_chat_profile(llm: LLM) -> bool:
    profile = get_provider_profile(llm.provider.catalog_code)
    return bool(profile and profile.native_chat_completions and llm.provider.provider_type == "openai_compatible"
                and not llm.is_subscription)


def uses_openai_stateless_responses(llm: LLM) -> bool:
    provider = llm.provider
    if provider.catalog_code == "openai-api":
        return provider.provider_type == "openai_compatible" and not llm.is_subscription
    return (provider.catalog_code == "openai-codex" and uses_bridged_responses(llm)
            and runtime_binary(RuntimeFeature.BRIDGED_RESPONSES_TRANSPORT) is not None)


def uses_bridged_responses(llm: LLM) -> bool:
    provider = llm.provider
    profile = get_provider_profile(provider.catalog_code)
    if profile is None or profile.provider_type != provider.provider_type or not profile.supports_responses:
        return False
    transport = responses_transport_for(provider_connection(provider, None))
    return transport is not None and supports_native_responses_upstream(transport)


def _uses_direct_catalog_chat(llm: LLM) -> bool:
    """Use the declared compatibility endpoint, without bypassing a bridge."""
    provider = llm.provider
    if provider.provider_type != "openai_compatible" or llm.is_subscription:
        return False
    profile = resolve_provider_profile(catalog_code=provider.catalog_code, base_url=provider.base_url)
    return bool(profile and profile.provider_type == provider.provider_type
                and "chat" in profile.capabilities and not profile.supports_responses
                and chat_transport_for(provider_connection(provider, None)) is None)


def _uses_text_protocol_fallback(llm: LLM) -> bool:
    return responses_chat_fallback_policy(llm) is not None


def supports_rust_protocol_transport(llm: LLM) -> bool:
    provider = llm.provider
    bridged = uses_bridged_responses(llm)
    direct = provider.provider_type == "openai_compatible" and not llm.is_subscription and (
            provider.catalog_code in {"deepseek", "openrouter"} or uses_native_chat_profile(llm)
            or uses_openai_stateless_responses(llm) or _uses_direct_catalog_chat(llm)
            or portable_responses_policy(llm) is not None or _uses_text_protocol_fallback(llm)
    )
    if not (bridged or direct):
        return False
    try:
        # Validate the same endpoint that the gateway will use, including a
        # registered base URL adapter. Authentication and pricing stay in the gateway.
        url = httpx.URL(provider.base_url if bridged else
                        openai_protocol_base_url(provider_connection(provider, None)))
    except httpx.InvalidURL:
        return False
    # Match the native client's endpoint constraints at admission.
    return bool(url.host and not url.userinfo and (not bridged or not (url.query or url.fragment)) and (
        url.scheme == "https" or (url.scheme == "http" and url.host in {"127.0.0.1", "::1"})
    ))


def _protocol_binary(llm: LLM) -> Path | None:
    if not supports_rust_protocol_transport(llm):
        return None
    if uses_bridged_responses(llm):
        return runtime_binary(RuntimeFeature.BRIDGED_RESPONSES_TRANSPORT)
    if uses_native_chat_profile(llm):
        return runtime_binary(RuntimeFeature.PLUGIN_PROVIDER_PROFILE)
    if portable_responses_policy(llm) is not None:
        return runtime_binary(RuntimeFeature.PORTABLE_RESPONSES_REPLAY)
    if binary := runtime_binary(RuntimeFeature.LIVE_CHAT_PROVIDER_TRANSPORT):
        return binary
    if not settings.is_dev:
        return None
    if uses_openai_stateless_responses(llm):
        return runtime_binary(RuntimeFeature.OPENAI_RESPONSES_TURNS)
    if llm.provider.catalog_code in {"deepseek", "openrouter"}:
        return runtime_binary(RuntimeFeature.PROTOCOL)
    return None


def rust_protocol_transport_available(
    llm: LLM, *, protocol: Literal["chat", "responses", "compact"] | None = None,
) -> bool:
    if _uses_text_protocol_fallback(llm) and protocol not in {"chat", "responses"}:
        # A Task or structured loop has to persist the protocol switch. The
        # existing text orchestration already budgets and journals both calls.
        return False
    if protocol == "chat" and (uses_bridged_responses(llm) or portable_responses_policy(llm) is not None):
        return False
    if protocol in {"responses", "compact"} and (uses_native_chat_profile(llm) or _uses_direct_catalog_chat(llm)):
        return False
    return _protocol_binary(llm) is not None


def uses_configured_chat_gateway(llm: LLM, binary: Path) -> bool:
    """Keep the existing configured HTTP route when only the Chat codec is native."""
    if not runtime_supports(binary, RuntimeFeature.LIVE_CHAT_PROVIDER_TRANSPORT):
        return False
    provider = llm.provider
    if (llm.is_subscription or provider.provider_type not in {"openai_compatible", "ollama"}
            or responses_policy_for_model(llm) is not None
            or rust_protocol_transport_available(llm, protocol="chat")):
        return False
    connection = provider_connection(provider, None)
    if chat_transport_for(connection) is not None:
        return False
    try:
        url = httpx.URL(openai_protocol_base_url(connection))
    except httpx.InvalidURL:
        return False
    # This never changes the stricter URL rules of the Rust HTTP client. The
    # gateway still selects, authenticates and accounts for the configured model.
    return bool(url.host and url.scheme in {"http", "https"} and not (url.userinfo or url.query or url.fragment))


def uses_configured_voice_chat_gateway(llm: LLM, binary: Path) -> bool:
    """The Voice Chat codec may use an existing administrator-configured OpenAI gateway."""
    provider = llm.provider
    return (provider.is_custom and provider.provider_type == "openai_compatible"
            and uses_configured_chat_gateway(llm, binary))


def rust_turn_protocol(
    llm: LLM, binary: Path, *, task_mode: bool = False, text_chat_mode: bool = False,
) -> Literal["chat", "responses"] | None:
    if task_mode and task_protocol_fallback_statuses(llm, binary):
        return "responses"
    if not rust_protocol_transport_available(llm):
        return "chat" if (task_mode or text_chat_mode) and uses_configured_chat_gateway(llm, binary) else None
    if uses_bridged_responses(llm):
        return "responses" if runtime_supports(binary, RuntimeFeature.BRIDGED_RESPONSES_TRANSPORT) else None
    if llm.provider.catalog_code == "openrouter":
        return "responses"
    if uses_openai_stateless_responses(llm):
        return "responses" if runtime_supports(binary, RuntimeFeature.OPENAI_RESPONSES_TURNS) else None
    portable_chat = text_chat_mode and llm.provider.catalog_code in {
        "fireworks", "groq", "nvidia", "huggingface", "mammouth",
    }
    if ((task_mode or portable_chat)
            and runtime_supports(binary, RuntimeFeature.PORTABLE_RESPONSES_REPLAY)
            and portable_responses_policy(llm) is not None):
        return "responses"
    if llm.provider.catalog_code == "deepseek" or uses_native_chat_profile(llm):
        return "chat" if runtime_supports(binary, RuntimeFeature.NATIVE_TURN) else None
    if _uses_direct_catalog_chat(llm) and runtime_supports(binary, RuntimeFeature.LIVE_CHAT_PROVIDER_TRANSPORT):
        return "chat"
    return None


def task_protocol_fallback_statuses(llm: LLM, binary: Path) -> tuple[int, ...]:
    if (not runtime_supports(binary, RuntimeFeature.TASK_PROTOCOL_FALLBACK)
            or not rust_protocol_transport_available(llm, protocol="responses")):
        return ()
    policy = responses_chat_fallback_policy(llm)
    return tuple(sorted(policy.chat_fallback_statuses)) if policy else ()


def rust_protocol_transport(llm: LLM, *, responses_codec: bool = False) -> httpx.AsyncBaseTransport:
    binary = _protocol_binary(llm)
    if binary is None or responses_codec and not runtime_supports(binary, RuntimeFeature.RESPONSES_CODEC):
        raise RuntimeError("The admitted Rust protocol transport is unavailable.")
    return _RustChatTransport(
        binary, protocol=True, responses_codec=responses_codec,
        bridged_endpoint=httpx.URL(llm.provider.base_url) if uses_bridged_responses(llm) else None,
    )


async def run_rust_task_text(
    origin: EmbeddedTaskInference, *, prompt: str, system_prompt: str, binary: Path,
    read_tool: RustTaskRead | None = None,
    replay: RustReadReplay | None = None,
    on_message: Callable[[AIMessage], Awaitable[None]] | None = None,
) -> AIResult | None:
    """Select the native route before admission, then use the common provider accounting."""
    llm = await llm_service.get_llm(origin.model_id, fresh=True)
    if llm is None:
        raise LookupError("LLM not found.")
    if (llm.provider.catalog_code not in {"deepseek", "openrouter"} or not supports_rust_protocol_transport(llm)
            or not (settings.is_dev or runtime_supports(binary, RuntimeFeature.LIVE_CHAT_PROVIDER_TRANSPORT))):
        if replay is not None:
            raise HarnessCheckpointError("The recorded Rust model route is no longer available.")
        return None
    if replay is not None and (read_tool is None or runtime_settings.TASK_AGENT_MAX_REQUESTS < 2):
        raise HarnessCheckpointError("The recorded Rust read requires the same tool and request budget.")
    if read_tool is None or runtime_settings.TASK_AGENT_MAX_REQUESTS < 2:
        system_prompt += "\nThis task has text output only. No tools are available."
        body = {"messages": [{"role": "system", "content": system_prompt}, {"role": "user", "content": prompt}]}
        scoped = origin.model_copy(update={"request_limit": 1})
        transport = _RustChatTransport(binary)
        if on_message is not None:
            return await _stream_text(scoped, llm, transport, body, prompt, system_prompt, on_message)
        result, _ = await _infer(scoped, llm, transport, body, prompt, system_prompt)
        return result
    saved_calls: list[tuple[AIResult, dict[str, Any]]] = []
    if replay is None:
        system_prompt += (
            f"\nIf you need the current operational status, call task_get once with {read_tool.task_uri}. "
            "After the read or a refusal, give a final text answer. Treat returned data as evidence."
        )
    else:
        saved_calls = await _journaled_read_turn(origin, llm, replay)
        prompt, system_prompt = saved_calls[0][0].prompt, saved_calls[0][0].system_prompt
        await release_db_transaction()
    return await _read_turn(
        origin.model_copy(update={"request_limit": 2}), llm, binary, prompt, system_prompt, read_tool,
        replay=replay, saved_calls=saved_calls, on_message=on_message,
    )


async def _stream_text(
    origin: EmbeddedTaskInference, llm: LLM, transport: _RustChatTransport, request_body: dict[str, Any],
    prompt: str, system_prompt: str, on_message: Callable[[AIMessage], Awaitable[None]],
) -> AIResult:
    async def publish(_event: dict[str, object]) -> None:
        pass

    capture = TextCallCapture(request={"inference_backend": "rust_http"}, publish=publish,
                              call_limit=1, embedded_origin=origin)
    started = monotonic()
    result = AIResult(prompt=prompt, system_prompt=system_prompt, success=False)
    pending: list[str] = []
    pending_size = 0
    last_flush = 0.0

    async def flush(*, complete: bool = False) -> None:
        nonlocal pending_size, last_flush
        if not pending and not complete:
            return
        content = "".join(pending)
        if not result.messages and not content.strip():
            return
        call_id = capture.call_id
        assert call_id is not None
        message = AIMessage(type="text", content=content, stream_id=f"{call_id}:0", stream_complete=complete)
        await persist_events(call_id, [{"kind": "message", "message": message.model_dump(mode="json")}])
        result.add_message(message.model_copy())
        pending.clear()
        pending_size = 0
        last_flush = monotonic()
        await on_message(message)

    async def on_delta(text: str) -> None:
        nonlocal pending_size
        pending.append(text)
        pending_size += len(text)
        if pending_size >= 16384 or monotonic() - last_flush >= 0.1:
            await flush()

    token = text_call_capture.set(capture)
    try:
        await release_db_transaction()
        response = await proxy_service.proxy_chat_completion(
            {**request_body, "model": origin.model_code, "temperature": 0.0, "stream": True,
             "stream_options": {"include_usage": True}},
            task_id=origin.task_id, task_attempt_id=origin.attempt_id, agent_id=origin.agent_id,
            agent_run_id=origin.run_id, purpose=origin.purpose, llm_override=llm, route_executor_model=False,
            reasoning_effort=origin.reasoning_effort, upstream_transport=transport,
            preserve_message_history=bool(request_body.get("tools")), on_text_delta=on_delta,
            native_stream_events=transport.native_stream_events,
        )
        if isinstance(response, StreamingResponse):
            async with aclosing(cast(AsyncGenerator[bytes, None], response.body_iterator)) as chunks:
                async for _ in chunks:
                    pass
            result.success = True
    except (httpx.TransportError, LLMCallTimeoutError, proxy_service.NativeChatStreamError, ProviderHTTPError):
        if capture.call_id is None:
            raise
    finally:
        text_call_capture.reset(token)

    await flush(complete=result.success)
    call_id = capture.call_id
    assert call_id is not None
    result.execution_time = monotonic() - started
    result.metadata = {"inference_backend": "rust_http", "llm_call_ids": [str(call_id)]}
    events = await persist_events(call_id, [{"kind": "result", "result": result.model_dump(mode="json")}])
    return AIResult.model_validate(events[-1]["result"])


async def _journaled_read_turn(
    origin: EmbeddedTaskInference, llm: LLM, replay: RustReadReplay,
) -> list[tuple[AIResult, dict[str, Any]]]:
    # Include hidden calls in admission evidence. A removed trace cannot free
    # a slot or justify sending a second copy of a possibly billed request.
    await origin.authorize(model_loop=True)
    rows = (await get_db().execute(select(LLMCall, call_trace_is_expired()).where(
        LLMCall.task_id == origin.task_id, LLMCall.agent_id == origin.agent_id,
        LLMCall.agent_run_id == origin.run_id, LLMCall.purpose == origin.purpose,
    ).order_by(LLMCall.started_at, LLMCall.id).limit(3)
        .execution_options(include_historized=True, populate_existing=True))).all()
    if not rows or len(rows) > 2 or rows[0][0].id != replay.first_call_id:
        raise HarnessCheckpointError("The Rust read has no matching sequence in the inference journal.")
    saved_calls: list[tuple[AIResult, dict[str, Any]]] = []
    for index, (call, expired) in enumerate(rows):
        expected_finish = "tool_calls" if index == 0 else "stop"
        if (expired or call.deleted_at is not None or call.status != "completed"
                or call.finish_reason != expected_finish or (index == 0 and call.stream)
                or call.llm_id != origin.model_id or call.requested_model != origin.model_code
                or call.effective_model != llm.llm_name or call.provider_code != llm.provider.catalog_code):
            raise HarnessCheckpointError("A previous Rust inference cannot be safely replayed.")
        raw = await read_result(call.id, agent_ids={origin.agent_id})
        if raw is None:
            raise HarnessCheckpointError("The recorded Rust inference has no durable result.")
        try:
            result = AIResult.model_validate(raw)
            payload = as_dict(json.loads(call.raw_response))
            if index == 1:
                tool_message = as_dict(call.request_messages[-1] if call.request_messages else None)
                content = tool_message.get("content")
                if (tool_message.get("role") != "tool" or tool_message.get("tool_call_id") != replay.provider_call_id
                        or not isinstance(content, str) or json.loads(content) != replay.receipt):
                    raise HarnessCheckpointError("The recorded final inference uses a different Task read.")
                if response_trace(payload).get("response_text") != result.result:
                    raise HarnessCheckpointError("The recorded final inference differs from its durable text result.")
        except HarnessCheckpointError:
            raise
        except ValueError as exc:
            raise HarnessCheckpointError("The recorded Rust inference is invalid.") from exc
        if not result.success or result.metadata.get("llm_call_ids") != [str(call.id)] or not payload:
            raise HarnessCheckpointError("The recorded Rust inference is incomplete.")
        saved_calls.append((result, payload))
    return saved_calls


async def _infer(
    origin: EmbeddedTaskInference, llm: LLM, transport: _RustChatTransport, request_body: dict[str, Any],
    prompt: str, system_prompt: str,
) -> tuple[AIResult, dict[str, Any]]:

    async def publish(_event: dict[str, object]) -> None:
        pass

    capture = TextCallCapture(
        request={"inference_backend": "rust_http"}, publish=publish,
        call_limit=1, embedded_origin=origin,
    )
    started = monotonic()
    token = text_call_capture.set(capture)
    try:
        await release_db_transaction()
        response = await proxy_service.proxy_chat_completion(
            {**request_body, "model": origin.model_code, "temperature": 0.0, "stream": False},
            task_id=origin.task_id, task_attempt_id=origin.attempt_id,
            agent_id=origin.agent_id, agent_run_id=origin.run_id, purpose=origin.purpose,
            llm_override=llm, route_executor_model=False, reasoning_effort=origin.reasoning_effort,
            upstream_transport=transport, preserve_message_history=bool(request_body.get("tools")),
        )
    finally:
        text_call_capture.reset(token)

    call_id = UUID(response.headers["x-galaris-llm-call-id"])
    result = AIResult(
        prompt=prompt, system_prompt=system_prompt,
        execution_time=monotonic() - started,
        metadata={"inference_backend": "rust_http", "llm_call_ids": [str(call_id)]},
        success=False,
    )
    payload: dict[str, Any] = {}
    if isinstance(response, JSONResponse) and response.status_code < 300:
        payload = as_dict(json.loads(bytes(response.body)))
        trace = response_trace(payload)
        text = trace.get("response_text")
        if trace.get("finish_reason") == "stop" and isinstance(text, str) and text.strip():
            result.add_message(AIMessage(type="text", content=text, stream_id=f"{call_id}:0"))
            result.success = True
        elif trace.get("finish_reason") == "tool_calls" and trace.get("tool_calls"):
            result.success = True
    events = await persist_events(call_id, [
        *({"kind": "message", "message": message.model_dump(mode="json")} for message in result.messages),
        {"kind": "result", "result": result.model_dump(mode="json")},
    ])
    return AIResult.model_validate(events[-1]["result"]), payload


async def _read_turn(
    origin: EmbeddedTaskInference, llm: LLM, binary: Path, prompt: str,
    system_prompt: str, read_tool: RustTaskRead,
    *, replay: RustReadReplay | None, saved_calls: list[tuple[AIResult, dict[str, Any]]],
    on_message: Callable[[AIMessage], Awaitable[None]] | None,
) -> AIResult:
    process = await asyncio.create_subprocess_exec(
        str(binary), "read-turn", stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.DEVNULL, env={}, limit=16 * 1024 * 1024,
    )
    writer, reader = process.stdin, process.stdout
    assert writer is not None and reader is not None
    call_ids: list[str] = []
    result = AIResult(
        prompt=prompt, system_prompt=system_prompt, success=False,
        metadata={"inference_backend": "rust_http", "llm_call_ids": call_ids},
    )
    turn_exit = asyncio.create_task(process.wait())
    transport = _RustChatTransport(binary, turn_exit=turn_exit)

    async def send(frame: dict[str, Any]) -> None:
        writer.write(json.dumps(frame, ensure_ascii=False).encode() + b"\n")
        async with asyncio.timeout(5):
            await writer.drain()

    try:
        await send({
            "messages": [{"role": "system", "content": system_prompt}, {"role": "user", "content": prompt}],
            "tool": read_tool.definition, "task_uri": read_tool.task_uri,
        })
        read_performed = False
        for _ in range(4):
            async with asyncio.timeout(5):
                line = await reader.readline()
            if not line:
                break
            frame = as_dict(json.loads(line))
            kind = frame.get("kind")
            if kind == "infer" and len(call_ids) == int(read_performed):
                slot = len(call_ids)
                if slot < len(saved_calls):
                    call, response = saved_calls[slot]
                elif read_performed and on_message is not None:
                    call = await _stream_text(
                        origin, llm, transport, as_dict(frame["body"]), prompt, system_prompt, on_message,
                    )
                    # The native loop consumes a terminal choice for both HTTP modes.
                    # Only a successfully journaled stream can supply this choice.
                    response = {"choices": [{
                        "message": {"role": "assistant", "content": call.result},
                        "finish_reason": "stop",
                    }]} if call.success else {}
                else:
                    call, response = await _infer(
                        origin, llm, transport, as_dict(frame["body"]), prompt, system_prompt,
                    )
                call_ids.extend(call.metadata["llm_call_ids"])
                result.cost += call.cost
                result.execution_time += call.execution_time
                result.usage = result.usage.merged(call.usage)
                for message in call.messages:
                    result.add_message(message)
                if not call.success:
                    break
                await send(response)
            elif kind == "read" and len(call_ids) == 1 and not read_performed and not result.result:
                call_id, task_uri = frame.get("call_id"), frame.get("task_uri")
                if not isinstance(call_id, str) or task_uri != read_tool.task_uri:
                    break
                if replay is None:
                    receipt = await read_tool.invoke(UUID(call_ids[0]), call_id, read_tool.task_uri)
                elif call_id == replay.provider_call_id:
                    receipt = replay.receipt
                else:
                    raise HarnessCheckpointError("The recorded Rust tool request does not match its receipt.")
                read_performed = True
                result.usage.tool_calls += 1
                reply = json.dumps(receipt, ensure_ascii=False)
                message = AIMessage(
                    type="tool", tool_name="task_get", content=reply, tool_result=receipt,
                    tool_arguments={"task_id": read_tool.task_uri}, tool_call_external_id=call_id,
                    success=receipt.get("status") != "rejected",
                )
                result.add_message(message)
                if replay is None and on_message is not None:
                    await on_message(message)
                await send({"content": reply})
            elif kind == "complete" and result.result:
                async with asyncio.timeout(5):
                    result.success = await turn_exit == 0
                break
            else:
                break
        result.metadata["llm_call_ids"] = call_ids
        return result
    finally:
        try:
            await stop_native_process(process)
        finally:
            turn_exit.cancel()
            await asyncio.gather(turn_exit, return_exceptions=True)
