"""Transfer the accounted provider bytes to the Rust codec."""

import base64
from collections.abc import AsyncIterator, Awaitable, Callable
from pathlib import Path
from typing import Any, Literal
from uuid import UUID

from app.agent.contracts import AIMessage, AIResult
from core.native_runtime import NativeProcess, native_process
from core.util import as_dict
from .call_capture import TextCallCapture
from .inference_journal import CommittedJournalCancellation, persist_events


async def receive_reply_projection(process: NativeProcess) -> tuple[str, str | None]:
    frame = await process.receive("reply-projection")
    tail: object = frame.get("tail")
    reply: object = frame.get("reply")
    if not isinstance(tail, str) or (reply is not None and not isinstance(reply, str)):
        raise RuntimeError("The native conversation returned an invalid reply projection.")
    return tail, reply


async def relay_chunks(
    process: NativeProcess, stream: AsyncIterator[bytes],
    *, kind: str, on_frames: Callable[[list[dict[str, Any]]], Awaitable[None]],
) -> None:
    async for chunk in stream:
        for offset in range(0, len(chunk), 65536):
            part = chunk[offset:offset + 65536]
            await process.send({"chunk": base64.b64encode(part).decode()})
            frames: list[dict[str, Any]] = []
            while True:
                frame = await process.receive("continue", kind, "error")
                if frame["kind"] in {"continue", "error"}:
                    break
                frames.append(frame)
            await on_frames(frames)
            if frame["kind"] == "error":
                raise RuntimeError(str(frame["message"]))
    await process.send({"kind": "end"})


async def record_stream(
    binary: Path, protocol: Literal["chat", "responses"], stream: AsyncIterator[bytes],
    capture: TextCallCapture, result: AIResult,
    *, chat_gateway: bool = False, responses_gateway: bool = False,
    chat_thinking_tags: tuple[str, str] | None = None,
    chat_progressive_tools: bool = False,
    responses_structured: bool = False,
) -> dict[str, Any]:
    call_id = capture.call_id
    if call_id is None:
        raise RuntimeError("The native request has no persisted call.")
    result.metadata.update(llm_call_id=str(call_id), stream_decoder="rust")
    positions: dict[str, int] = {}

    async def record(frames: list[dict[str, Any]]) -> None:
        await _record_messages(call_id, capture, result, [as_dict(frame["message"]) for frame in frames], positions)

    command = (
        "responses-structured-journal" if responses_structured
        else "chat-text-journal" if chat_thinking_tags is not None
        else f"{protocol}-gateway-journal" if chat_gateway or responses_gateway
        else f"{protocol}-journal"
    )
    async with native_process(binary, command) as process:
        if chat_thinking_tags is not None:
            await process.send({
                "thinking_tags": chat_thinking_tags, "progressive_tools": chat_progressive_tools,
                "strict_turn": not chat_gateway,
            })
        await relay_chunks(process, stream, kind="message", on_frames=record)
        terminal = await process.receive("complete", "error")
        if terminal["kind"] == "error":
            raise RuntimeError(str(terminal["message"]))
        if await process.wait() != 0:
            raise RuntimeError("The Rust provider codec did not exit cleanly.")
        return as_dict(terminal.get("reply"))


async def _record_messages(
    call_id: UUID, capture: TextCallCapture, result: AIResult, frames: list[dict[str, Any]],
    positions: dict[str, int],
) -> None:
    if not frames:
        return
    messages = [
        AIMessage.model_validate(dict(frame, stream_id=f"{call_id}:{frame['stream_id']}"))
        for frame in frames
    ]
    payloads = [{"kind": "message", "message": message.model_dump(mode="json")} for message in messages]
    cancellation: CommittedJournalCancellation | None = None
    try:
        events = await persist_events(call_id, payloads)
    except CommittedJournalCancellation as exc:
        events = exc.events
        cancellation = exc
    for message in messages:
        result.add_message(message, stream_positions=positions)
    if cancellation is not None:
        raise cancellation
    for event in events:
        await capture.publish_event(event)


async def record_completion(
    binary: Path, protocol: Literal["chat", "responses"], body: object,
    capture: TextCallCapture, result: AIResult,
) -> None:
    call_id = capture.call_id
    if call_id is None:
        raise RuntimeError("The native request has no persisted call.")
    async with native_process(binary, "completion-journal") as process:
        await process.send({"protocol": protocol, "body": body})
        frame = await process.receive("complete", "error")
        if frame["kind"] == "error":
            raise RuntimeError(str(frame["message"]))
        if await process.wait() != 0:
            raise RuntimeError("The Rust completion codec did not exit cleanly.")
    result.metadata.update(llm_call_id=str(call_id), response_decoder="rust")
    await _record_messages(call_id, capture, result, [as_dict(message) for message in frame["messages"]], {})
