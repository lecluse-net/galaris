"""Relay accounted provider frames to a bounded Rust subprocess."""

import codecs
import json
from collections.abc import AsyncGenerator, Awaitable, Callable
from contextlib import aclosing, suppress
from typing import Any, cast
from uuid import UUID, uuid4

from fastapi.responses import StreamingResponse

from app.agent.contracts import AIResult
from core.database import release_db_transaction
from core.native_runtime import NativeProcess, RuntimeFeature, runtime_supports
from .contracts import ProtocolInferenceRequest
from .inference_execution import read
from .protocol_inference import protocol_response
from .provider_errors import NativeTurnOpeningError, ProviderHTTPError
from .rust_wire import relay_chunks


async def relay_responses(
    process: NativeProcess, stream: AsyncGenerator[bytes, None], *, on_text: Callable[[str], Awaitable[None]] | None = None,
    on_reasoning: Callable[[str, str], Awaitable[None]] | None = None,
) -> None:
    if runtime_supports(process.binary, RuntimeFeature.RESPONSES_CODEC):
        async def relay_text(frames: list[dict[str, Any]]) -> None:
            for frame in frames:
                reasoning_id = frame.get("reasoning_id")
                if isinstance(reasoning_id, str):
                    if on_reasoning is not None:
                        await on_reasoning(reasoning_id, str(frame["text"]))
                elif on_text is not None:
                    await on_text(str(frame["text"]))

        async with aclosing(stream) as chunks:
            await relay_chunks(process, chunks, kind="delta", on_frames=relay_text)
        return
    decoder = codecs.getincrementaldecoder("utf-8")()
    line_tail = ""
    async with aclosing(stream) as chunks:
        async for chunk in chunks:
            *lines, line_tail = (line_tail + decoder.decode(chunk)).split("\n")
            for line in lines:
                if not line.startswith("data:"):
                    continue
                payload = line[5:].strip()
                if not payload or payload == "[DONE]":
                    continue
                await process.send({"data": payload})
                progress = await process.receive("continue", "delta") if on_text else await process.receive("continue")
                if progress["kind"] == "delta":
                    assert on_text is not None
                    await on_text(str(progress["text"]))
    if line_tail.strip() or decoder.decode(b"", final=True):
        raise RuntimeError("The provider left an unfinished Responses event.")
    await process.send({"kind": "end"})


async def infer_native_stream(
    process: NativeProcess, request: ProtocolInferenceRequest, *, inference_id: UUID | None = None,
    on_text: Callable[[str], Awaitable[None]] | None = None,
    on_reasoning: Callable[[str, str], Awaitable[None]] | None = None,
    on_opened: Callable[[], Awaitable[None]] | None = None,
) -> AIResult:
    key = inference_id or uuid4()
    await release_db_transaction()
    try:
        response = await protocol_response(request, inference_id=key)
    except Exception as exc:
        if on_opened is not None:
            raise NativeTurnOpeningError(exc) from exc
        raise
    if not isinstance(response, StreamingResponse):
        if on_opened is not None:
            payload: object = bytes(response.body).decode(errors="replace")
            with suppress(ValueError):
                payload = json.loads(bytes(response.body))
            error = ProviderHTTPError(response.status_code, str(request.body.get("model", "")), payload)
            raise NativeTurnOpeningError(error) from error
        raise RuntimeError(f"The provider refused the Rust request (HTTP {response.status_code}).")
    if on_opened is not None:
        try:
            await on_opened()
        except BaseException as error:
            from anyio import CancelScope
            from .inference_execution import command, events

            try:
                with CancelScope(shield=True), suppress(LookupError, ValueError):
                    await command(key, "stop", uuid4())
                    async for _ in events(key):
                        pass
            except Exception as cleanup_error:
                error.add_note(f"Could not close the durable provider opening: {type(cleanup_error).__name__}")
            raise
    await relay_responses(
        process, cast(AsyncGenerator[bytes, None], response.body_iterator), on_text=on_text, on_reasoning=on_reasoning,
    )
    snapshot = await read(key)
    result = snapshot.attempts[-1].result
    if result is None or not result.success:
        raise RuntimeError("The Rust request has no successful durable provider call.")
    return result
