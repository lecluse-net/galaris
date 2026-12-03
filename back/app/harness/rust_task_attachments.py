"""Project canonical Task attachments for live native inference, never for a journal."""

from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field, replace
from hashlib import sha256
import re
from typing import Literal, cast
from uuid import UUID

from anyio import CancelScope
from pydantic import JsonValue

from app.agent.contracts import AgentRunRequest, TaskMessage
from app.file_share import ResourceContext, ResourceDescriptor
from app.llm import LLM, normalized_media_type, supports_native_input
from app.llm.contracts import TaskAttachmentManifest, TaskAttachmentRefGroup, canonical_task_attachment_uri
from core.database import release_db_transaction
from core.params import runtime_settings

from .media import NativeInput, NativeMediaPart, WIRE_IMAGE_TYPES, native_attachment_content, prepare_native_inputs


_ATTACHMENT_FIELDS = ("attachments", "file_ids", "resource_uris")
_UNRESOLVED = (
    "[An attachment was not supplied because its canonical resource could not be resolved. "
    "Do not infer unseen content.]"
)
_INACCESSIBLE = NativeInput(reason="resource unavailable or access denied")
_UUID_SEGMENT = r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}"
_IMMUTABLE_DOCUMENT_ATTACHMENT = re.compile(rf"document://{_UUID_SEGMENT}/attachments/{_UUID_SEGMENT}")
_PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
TASK_ATTACHMENT_IMAGE_BYTES_LIMIT = 8 * 1024 * 1024


@dataclass(frozen=True)
class TaskAttachmentGroup:
    """Content for one original user turn, or a note after an assistant turn.

    An absent history index binds these parts to the current Task prompt. Only
    build wire parts after selecting the current provider protocol. The
    projection is intentionally not an inference request or checkpoint DTO.
    """

    history_index: int | None
    parts: tuple[NativeMediaPart, ...] = field(repr=False)

    def wire_content(self, protocol: Literal["chat", "responses"]) -> list[dict[str, JsonValue]]:
        """Return transient user content. Do not retain it in a request record."""
        return native_attachment_content(self.parts, protocol)


def _declares_attachments(message: Mapping[str, object]) -> bool:
    # Malformed declarations still count: the caller must report them, not
    # accidentally execute a text-only task. Objective links are not declarations.
    return any(message.get(field) for field in _ATTACHMENT_FIELDS)


def task_has_attachments(request: AgentRunRequest) -> bool:
    """Detect explicit file inputs without resolving resources or scanning prompt text."""
    return bool(request.attachments) or _declares_attachments(request.task_data) or any(
        _declares_attachments(message) for message in request.conversation_history
    )


def _attachment_references(
    source: Mapping[str, object], index: int | None, *,
    additional: Sequence[Mapping[str, object]] = (),
) -> TaskAttachmentRefGroup:
    unresolved = False
    try:
        message = TaskMessage.model_validate(dict(source))
    except (TypeError, ValueError):
        message = TaskMessage()
        unresolved = _declares_attachments(source)
    if any(source.get(field) and not isinstance(source[field], list) for field in _ATTACHMENT_FIELDS):
        unresolved = True
    unresolved |= any(not attachment.uri for attachment in message.attachments)
    if _declares_attachments(source) and not message.resource_references:
        unresolved = True
    candidate_uris = [*message.resource_references, *(attachment.get("uri") for attachment in additional)]
    uris: list[str] = []
    for candidate in candidate_uris:
        if not isinstance(candidate, str):
            unresolved = True
            continue
        try:
            uris.append(canonical_task_attachment_uri(candidate))
        except ValueError:
            unresolved = True
    return TaskAttachmentRefGroup(history_index=index, uris=tuple(dict.fromkeys(uris)), unavailable=unresolved)


def build_task_attachment_manifest(request: AgentRunRequest) -> TaskAttachmentManifest:
    """Keep ordered references only, without resolving resources or recording credentials."""
    history_size = len(request.conversation_history)
    if not task_has_attachments(request):
        return TaskAttachmentManifest(history_size=history_size, groups=())
    current = _attachment_references(request.task_data, None, additional=request.attachments)
    history = tuple(_attachment_references(message, index) for index, message in enumerate(request.conversation_history))
    # The current occurrence wins, then the newest history occurrence. Restore
    # chronological order for insertion at the original message positions.
    seen: set[str] = set()
    groups: list[TaskAttachmentRefGroup] = []
    for source in (current, *reversed(history)):
        uris = tuple(uri for uri in source.uris if uri not in seen)
        seen.update(uris)
        if uris or source.unavailable:
            groups.append(TaskAttachmentRefGroup(
                history_index=source.history_index, uris=uris, unavailable=source.unavailable,
            ))
    return TaskAttachmentManifest(history_size=history_size, groups=tuple(reversed(groups)))


def _strict_png_uri(manifest: TaskAttachmentManifest) -> str | None:
    if manifest.history_size or len(manifest.groups) != 1:
        return None
    group = manifest.groups[0]
    if group.history_index is not None or group.unavailable or len(group.uris) != 1:
        return None
    uri = group.uris[0]
    return uri if _IMMUTABLE_DOCUMENT_ATTACHMENT.fullmatch(uri) else None


def admitted_task_png_manifest(
    data: Mapping[str, object], *, max_files: int = 1,
) -> TaskAttachmentManifest | None:
    """Keep ordered, distinct Document attachment declarations and nothing else."""
    raw: object = data.get("resource_uris")
    if not isinstance(raw, list):
        return None
    declarations = cast(list[object], raw)
    if not 1 <= len(declarations) <= max_files or data.get("attachments") or data.get("file_ids"):
        return None
    uris = tuple(uri for uri in declarations if isinstance(uri, str) and _IMMUTABLE_DOCUMENT_ATTACHMENT.fullmatch(uri))
    if len(uris) != len(declarations) or len(set(uris)) != len(uris):
        return None
    group = _attachment_references(data, None)
    if group.unavailable or group.uris != uris:
        return None
    return TaskAttachmentManifest(groups=(group,))


def task_png_delivery_fingerprint(manifest: TaskAttachmentManifest) -> str:
    uri = _strict_png_uri(manifest)
    if uri is None:
        raise ValueError("The admitted Task has no exact PNG attachment.")
    return sha256(f"legacy-task-immutable-png/v1\n{uri}".encode()).hexdigest()


async def require_task_png_access(
    manifest: TaskAttachmentManifest, model: LLM, ctx: ResourceContext, *,
    max_binary_bytes: int = TASK_ATTACHMENT_IMAGE_BYTES_LIMIT,
) -> ResourceDescriptor:
    """Verify live read authority and raw-image support without loading image bytes."""
    from app.file_share import accessible_resource_info

    uri = _strict_png_uri(manifest)
    if uri is None or not supports_native_input(model, "image/png"):
        raise PermissionError("The admitted Task requires its original native PNG attachment.")
    info = await accessible_resource_info(ctx, uri, "read")
    if info is None:
        raise PermissionError("The admitted Task PNG attachment is not readable.")
    if (
        info.uri != uri or info.is_collection
        or normalized_media_type(info.media_type, info.name) != "image/png"
        or info.size is None
        or not 0 < info.size <= min(max_binary_bytes, runtime_settings.PYDANTIC_AI_BINARY_INPUT_MAX_BYTES)
    ):
        raise PermissionError("The admitted Task PNG attachment cannot be delivered in full.")
    return info


async def project_task_attachments(
    manifest: TaskAttachmentManifest, model: LLM, *, agent_id: int, task_id: UUID,
    max_binary_bytes: int, prompt: str, system_prompt: str, language: str | None = None,
    tools: Sequence[dict[str, JsonValue]] = (),
    strict_png: bool = False,
) -> tuple[TaskAttachmentGroup, ...]:
    """Resolve current ACLs and prepare per-message media for a *new* provider call.

    The caller owns the admitted Task lease and must recheck it before sending
    the live request. Skip this function on replay. The caller budgets raw
    image bytes and independently bounds encoded frames, including tools and
    history. Only images travel raw on this path. Documents,
    audio and video use the common bounded text/vision fallback or produce
    an explicit notice when they could not be supplied.
    """
    if not manifest.groups:
        return ()
    if max_binary_bytes < 0:
        raise ValueError("Task attachment preparation requires a valid byte budget.")
    from app.console import ConsoleRunResource, SshConnectionConfig, resolve_ssh_connection

    ctx = ResourceContext(agent_id, "internal", task_id, language=language)
    expected_png = (await require_task_png_access(manifest, model, ctx, max_binary_bytes=max_binary_bytes)
                    if strict_png else None)
    console_uris = {uri for source in manifest.groups for uri in source.uris if uri.startswith("console://")}

    async def active_console_config() -> SshConnectionConfig | None:
        try:
            return await resolve_ssh_connection(agent_id)
        except ValueError:
            return None

    console_config = await active_console_config() if console_uris else None
    console = ConsoleRunResource(console_config) if console_config is not None else None
    if console is not None:
        ctx = replace(ctx, console_resource=console)

    async def validate_materialized(uri: str) -> None:
        if uri in console_uris:
            active = await active_console_config()
            await release_db_transaction()
            if active is None or active != console_config:
                raise PermissionError("The Console connection no longer authorizes this Task attachment.")

    current: list[TaskMessage] = []
    history: list[TaskMessage] = []
    for source in manifest.groups:
        # Prompt contains the caller's already compiled Task text and history.
        # These synthetic snapshots restore only the per-message resource slots.
        message = TaskMessage(resource_uris=[uri for uri in source.uris if console is not None or uri not in console_uris])
        (current if source.history_index is None else history).append(message)
    try:
        if console_uris:
            # The SFTP read never holds the transaction used to resolve credentials.
            await release_db_transaction()
        authorized = await prepare_native_inputs(
            model, ctx, current, history,
            prompt=prompt, system_prompt=system_prompt, tools=tools,
            transport_accepts=WIRE_IMAGE_TYPES.__contains__, max_binary_bytes=max_binary_bytes,
            validate_materialized=validate_materialized if console is not None else None,
            required_native_media="image/png" if strict_png else None,
        ) if any(message.resource_references for message in (*current, *history)) else {}
    finally:
        if console is not None:
            with CancelScope(shield=True):
                await console.close()
    if console is not None:
        # Metadata and materialization were bound to one target. Recheck
        # after closing it and before passing any prepared bytes onward.
        try:
            await validate_materialized(next(iter(console_uris)))
        except PermissionError:
            authorized = {uri: value for uri, value in authorized.items() if uri not in console_uris}
    if expected_png is not None:
        media = authorized.get(expected_png.uri, _INACCESSIBLE).content
        if (media is None or media.identifier != expected_png.uri or media.media_type != "image/png"
                or len(media.data) != expected_png.size or not media.data.startswith(_PNG_SIGNATURE)):
            raise PermissionError("The admitted Task PNG attachment was not delivered in full.")
        await release_db_transaction()
        observed = await require_task_png_access(manifest, model, ctx, max_binary_bytes=max_binary_bytes)
        if observed.size != expected_png.size:
            raise PermissionError("The admitted Task PNG attachment changed during delivery.")
    groups: list[TaskAttachmentGroup] = []
    for source in manifest.groups:
        parts: list[NativeMediaPart] = [_UNRESOLVED] if source.unavailable else []
        for uri in source.uris:
            parts.extend(authorized.get(uri, _INACCESSIBLE).parts(uri))
        if parts:
            groups.append(TaskAttachmentGroup(source.history_index, tuple(parts)))
    return tuple(groups)
