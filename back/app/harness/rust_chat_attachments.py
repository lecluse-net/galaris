"""Preserve canonical attachments in their source message through native Chat."""

from collections.abc import Mapping, Sequence
from typing import Literal

from pydantic import JsonValue

from app.agent import message_history_role, message_prompt
from app.agent.contracts import TaskMessage
from app.file_share import ResourceContext, ResourceDescriptor
from app.llm import LLM, normalized_media_type, supports_native_input
from app.llm.contracts import RoundAttachmentGroup, RoundAttachmentManifest, canonical_round_attachment_uri
from core.database import release_db_transaction
from core.params import runtime_settings
from core.util import ResourceUriError, parse_resource_uri

from .media import NativeInput, NativeMediaPart, WIRE_IMAGE_TYPES, native_attachment_content, prepare_native_inputs


_UNRESOLVED = "[A Chat attachment could not be identified by its canonical resource URI. Do not infer unseen content.]"
# Base64 expands the image payload. Leave room for the original prompt, tools
# and gateway fields below the runtime transport's 16 MiB request limit.
ROUND_ATTACHMENT_IMAGE_BYTES_LIMIT = 8 * 1024 * 1024


def immutable_document_attachment_manifest(manifest: RoundAttachmentManifest) -> bool:
    """Keep immutable Document attachment UUIDs, not editable document heads."""
    for group in manifest.groups:
        if group.unavailable or not group.uris:
            return False
        for uri in group.uris:
            try:
                reference = parse_resource_uri(uri)
            except ResourceUriError:
                return False
            if (reference.scheme != "document" or reference.is_collection
                    or len(reference.segments) != 3 or reference.segments[1] != "attachments"):
                return False
    return True


async def local_chat_png_attachments_are_eligible(
    manifest: RoundAttachmentManifest, llm: LLM, *, agent_id: int,
) -> bool:
    """Preflight only new local Chat admissions, without materializing any bytes."""
    from app.file_share import accessible_resource_info

    if not immutable_document_attachment_manifest(manifest) or not supports_native_input(llm, "image/png"):
        return False
    ctx = ResourceContext(agent_id, "internal", language=manifest.language)
    remaining = min(ROUND_ATTACHMENT_IMAGE_BYTES_LIMIT, runtime_settings.PYDANTIC_AI_BINARY_INPUT_MAX_BYTES)
    for group in manifest.groups:
        for uri in group.uris:
            info = await accessible_resource_info(ctx, uri, "read")
            if (info is None or info.uri != uri or info.is_collection or info.size is None
                    or not 0 < info.size <= remaining or normalized_media_type(info.media_type, info.name) != "image/png"):
                return False
            remaining -= info.size
    return True


def _revision(info: ResourceDescriptor) -> tuple[object, ...]:
    # Match the prepared-document reader's identity rule. Reading a managed
    # document can update access metadata without changing its content revision.
    modified_at = None if info.revision is not None or info.checksum else info.modified_at
    return (info.uri, info.name, info.media_type, info.size, info.revision, info.checksum, info.etag, modified_at)


def chat_history_slots(
    messages: Sequence[TaskMessage], agent_id: int,
) -> list[tuple[TaskMessage, dict[str, JsonValue]]]:
    slots: list[tuple[TaskMessage, dict[str, JsonValue]]] = []
    for message in messages:
        role = message_history_role(message, self_agent_id=agent_id)
        content = message_prompt(message, self_agent_id=agent_id).strip()
        if role is not None and content:
            slots.append((message, {"role": role, "content": content}))
    return slots


def build_round_attachment_manifest(
    history: Sequence[tuple[TaskMessage, dict[str, JsonValue]]],
    current: Sequence[Mapping[str, object]], prompt: str, *, language: str,
) -> RoundAttachmentManifest | None:
    if not any(message.resource_references or message.attachments for message, _ in history) and not any(
        raw.get("resource_uris") or raw.get("attachments") or raw.get("file_ids") for raw in current
    ):
        return None
    # Match the controller's existing rendering exactly, with or without its
    # server-owned context prefix. Offsets are Unicode positions in this string.
    rendered = [(raw, text) for raw in current if (text := message_prompt(raw)).strip()]
    suffix = "\n\n".join(text for _, text in rendered)
    if not prompt.endswith(suffix):
        raise ValueError("The admitted Chat prompt does not match its messages.")
    offset = len(prompt) - len(suffix)
    sources: list[tuple[TaskMessage, int | None, int | None]] = [
        (message, index, None) for index, (message, _) in enumerate(history)
    ]
    for raw, text in rendered:
        offset += len(text)
        sources.append((TaskMessage.model_validate(raw), None, offset))
        offset += 2
    # Only one copy of each resource, preferring the newest explicit occurrence.
    # The other occurrences retain their original canonical URI in the text.
    groups: list[RoundAttachmentGroup] = []
    seen: set[str] = set()
    for message, history_index, prompt_offset in reversed(sources):
        uris: list[str] = []
        unavailable = any(not attachment.uri for attachment in message.attachments)
        for value in message.resource_references:
            try:
                uri = canonical_round_attachment_uri(value)
            except ValueError:
                unavailable = True
                continue
            if uri not in seen:
                seen.add(uri)
                uris.append(uri)
        if uris or unavailable:
            groups.append(RoundAttachmentGroup(history_index=history_index, prompt_offset=prompt_offset,
                                               uris=tuple(uris), unavailable=unavailable))
    return RoundAttachmentManifest(language=language, history_size=len(history),
                                   groups=tuple(reversed(groups))) if groups else None


async def project_round_attachments(
    manifest: RoundAttachmentManifest, llm: LLM, *, agent_id: int,
    protocol: Literal["chat", "responses"], prompt: str, system_prompt: str,
    history_text: Sequence[str], tools: Sequence[dict[str, JsonValue]], max_binary_bytes: int,
) -> list[list[dict[str, JsonValue]]]:
    """Read with the conversation agent's current ACL, never a Task's grants."""
    from app.file_share import resource_info as live_resource_info

    ctx = ResourceContext(agent_id, "internal", language=manifest.language)
    denied = NativeInput(reason="resource unavailable, access denied, or revision changed")
    fingerprints: dict[str, tuple[object, ...]] = {}
    for group in manifest.groups:
        for uri in group.uris:
            try:
                info = await live_resource_info(ctx, uri)
            except Exception:
                continue
            fingerprints[uri] = _revision(info)
    await release_db_transaction()

    historical_uris = {group.history_index: group.uris for group in manifest.groups if group.history_index is not None}
    history = [TaskMessage(text=text, resource_uris=[uri for uri in historical_uris.get(index, ()) if uri in fingerprints])
               for index, text in enumerate(history_text)]
    current = [TaskMessage(resource_uris=[uri for uri in group.uris if uri in fingerprints])
               for group in manifest.groups if group.prompt_offset is not None]
    prepared: dict[str, NativeInput] = await prepare_native_inputs(
        llm, ctx, current, history, prompt=prompt, system_prompt=system_prompt, tools=tools,
        transport_accepts=WIRE_IMAGE_TYPES.__contains__, max_binary_bytes=max_binary_bytes,
    ) if fingerprints else {}
    await release_db_transaction()

    # Each successful read must still refer to the current authorized revision
    # when the worker is ready to compose the provider request.
    for uri, material in tuple(prepared.items()):
        if material.content is None and not material.prepared_parts:
            continue
        try:
            latest = await live_resource_info(ctx, uri)
            unchanged = fingerprints[uri] == _revision(latest)
        except Exception:
            unchanged = False
        if not unchanged:
            prepared[uri] = denied

    contents: list[list[dict[str, JsonValue]]] = []
    for group in manifest.groups:
        parts: list[NativeMediaPart] = [_UNRESOLVED] if group.unavailable else []
        for uri in group.uris:
            parts.extend(prepared.get(uri, denied).parts(uri))
        contents.append(native_attachment_content(parts, protocol))
    return contents
