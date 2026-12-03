"""Compose native media without changing the durable provider request."""

from __future__ import annotations

import json

from pydantic import JsonValue

from app.harness.rust_chat_attachments import ROUND_ATTACHMENT_IMAGE_BYTES_LIMIT, project_round_attachments
from app.harness.rust_task_attachments import (
    TASK_ATTACHMENT_IMAGE_BYTES_LIMIT, project_task_attachments, task_png_delivery_fingerprint,
)
from app.llm import LLM
from app.llm.contracts import ProtocolInferenceRequest
from app.llm.facade import EmbeddedRoundInference, EmbeddedTaskInference, embedded_media_inference
from core.database import release_db_transaction


_COMPOSED_BYTES = 15 * 1024 * 1024


async def compose_task_attachment_body(request: ProtocolInferenceRequest, llm: LLM) -> dict[str, JsonValue]:
    """Authorize and materialize only for a live physical exchange, never a replay."""
    manifest, origin = request.task_attachments, request.embedded_origin
    protocol = request.protocol
    if manifest is None or not isinstance(origin, EmbeddedTaskInference) or protocol == "compact":
        raise ValueError("Missing native Task attachment authority.")
    request.require_task_attachment_binding()
    key = "messages" if protocol == "chat" else "input"
    text_type = "text" if protocol == "chat" else "input_text"
    first = 1 if protocol == "chat" else 0
    current = first + manifest.history_size
    messages = request.body.get(key)
    if not isinstance(messages, list) or len(messages) <= current:
        raise ValueError("The admitted Task attachment positions no longer match the transcript.")
    turn = messages[current]
    if not isinstance(turn, dict) or turn.get("role") != "user" or turn.get("content") != request.prompt:
        raise ValueError("The admitted Task attachment positions no longer match the transcript.")
    tools = request.body.get("tools")
    expected_png = await origin.authorize_attachment_delivery()
    await release_db_transaction()
    try:
        if expected_png is not None and (protocol != "responses" or task_png_delivery_fingerprint(manifest) != expected_png):
            raise PermissionError("The admitted Task PNG manifest changed.")
        groups = await project_task_attachments(
            manifest, llm, agent_id=origin.agent_id, task_id=origin.task_id,
            max_binary_bytes=TASK_ATTACHMENT_IMAGE_BYTES_LIMIT, prompt=request.prompt, system_prompt=request.system_prompt,
            tools=[] if not isinstance(tools, list) else [tool for tool in tools if isinstance(tool, dict)],
            strict_png=expected_png is not None,
        )
        contents = {
            current if group.history_index is None else first + group.history_index: group.wire_content(protocol)
            for group in groups
        }
    except Exception:
        raise RuntimeError("The admitted Task attachments could not be prepared.") from None
    if set(contents) != {
        current if group.history_index is None else first + group.history_index for group in manifest.groups
    }:
        raise RuntimeError("The admitted Task attachments could not be located in the transcript.")
    decorated: list[JsonValue] = []
    for index, message in enumerate(messages):
        parts = contents.get(index)
        if parts is None:
            decorated.append(message)
            continue
        if not isinstance(message, dict) or not isinstance(text := message.get("content"), str):
            raise ValueError("The admitted Task attachment positions no longer match the transcript.")
        if message.get("role") == "user":
            decorated.append({**message, "content": [{"type": text_type, "text": text}, *parts]})
        elif index < current and message.get("role") == "assistant":
            # Images are user inputs in both protocols. Keep the assistant's
            # original text and place the attachment immediately after it.
            decorated.append(message)
            decorated.append({"role": "user", "content": [
                {"type": text_type, "text": "Attachments from the preceding assistant message."}, *parts,
            ]})
        else:
            raise ValueError("A Task attachment cannot be appended to this message role.")
    body = dict(request.body)
    body[key] = decorated
    if len(json.dumps(body, separators=(",", ":"), ensure_ascii=False).encode()) >= _COMPOSED_BYTES:
        raise ValueError("The composed Task attachment request exceeds the provider body limit.")
    await origin.authorize(model_loop=True)
    await release_db_transaction()
    return body


async def compose_round_attachment_body(request: ProtocolInferenceRequest, llm: LLM) -> dict[str, JsonValue]:
    """Use a live text round's authority, preserving original message placement."""
    manifest, origin = request.round_attachments, request.embedded_origin
    protocol = request.protocol
    if manifest is None or not isinstance(origin, EmbeddedRoundInference) or origin.audio or protocol == "compact":
        raise ValueError("Missing native Chat attachment authority.")
    request.require_round_attachment_binding()
    key = "messages" if protocol == "chat" else "input"
    text_type = "text" if protocol == "chat" else "input_text"
    first = 1 if protocol == "chat" else 0
    current = first + manifest.history_size
    messages = request.body.get(key)
    if not isinstance(messages, list) or len(messages) <= current:
        raise ValueError("The admitted Chat attachment positions no longer match their transcript.")
    entry = messages[current]
    if not isinstance(entry, dict) or entry.get("role") != "user" or entry.get("content") != request.prompt:
        raise ValueError("The admitted Chat attachment positions no longer match their transcript.")
    history_text: list[str] = []
    for message in messages[first:current]:
        if not isinstance(message, dict) or not isinstance(content := message.get("content"), str):
            raise ValueError("The admitted Chat history is not a canonical text transcript.")
        history_text.append(content)
    for group in manifest.groups:
        if group.history_index is not None:
            message = messages[first + group.history_index]
            if not isinstance(message, dict) or message.get("role") not in {"user", "assistant"}:
                raise ValueError("A Chat attachment is attached to an unsupported historical role.")
        elif group.prompt_offset is None or group.prompt_offset > len(request.prompt):
            raise ValueError("A Chat attachment points outside the current input.")

    tools = request.body.get("tools")
    await origin.authorize(model_loop=True)
    await release_db_transaction()
    try:
        async with embedded_media_inference(origin):
            contents = await project_round_attachments(
                manifest, llm, agent_id=origin.agent_id, protocol=protocol,
                prompt=request.prompt, system_prompt=request.system_prompt, history_text=history_text,
                tools=[] if not isinstance(tools, list) else [tool for tool in tools if isinstance(tool, dict)],
                max_binary_bytes=ROUND_ATTACHMENT_IMAGE_BYTES_LIMIT,
            )
    except Exception:
        raise RuntimeError("The admitted Chat attachments could not be prepared.") from None

    historical: dict[int, list[dict[str, JsonValue]]] = {}
    spans: list[tuple[int, list[dict[str, JsonValue]]]] = []
    for group, parts in zip(manifest.groups, contents, strict=True):
        if group.history_index is None:
            assert group.prompt_offset is not None
            spans.append((group.prompt_offset, parts))
        else:
            historical[first + group.history_index] = parts

    decorated: list[JsonValue] = []
    for index, message in enumerate(messages):
        if index == current and spans:
            prompt = request.prompt
            cursor = 0
            ordered_parts: list[JsonValue] = []
            for offset, media in spans:
                ordered_parts.append({"type": text_type, "text": prompt[cursor:offset]})
                ordered_parts.extend(media)
                cursor = offset
            if cursor < len(prompt):
                ordered_parts.append({"type": text_type, "text": prompt[cursor:]})
            decorated.append({**entry, "content": ordered_parts})
        elif (media := historical.get(index)) is not None:
            assert isinstance(message, dict)
            if message["role"] == "assistant":
                decorated.append(message)
                decorated.append({"role": "user", "content": [
                    {"type": text_type, "text": "Attachments from the preceding assistant message."}, *media,
                ]})
            else:
                decorated.append({**message, "content": [
                    {"type": text_type, "text": message["content"]}, *media,
                ]})
        else:
            decorated.append(message)
    body: dict[str, JsonValue] = {**request.body, key: decorated}
    if len(json.dumps(body, separators=(",", ":"), ensure_ascii=False).encode()) >= _COMPOSED_BYTES:
        raise ValueError("The composed Chat attachment request exceeds the provider body limit.")
    await origin.authorize(model_loop=True)
    await release_db_transaction()
    return body
