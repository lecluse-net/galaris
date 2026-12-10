"""URI-oriented virtual file facade across Galaris resource providers."""

from __future__ import annotations

import base64
import asyncio
import json
import hashlib
import mimetypes
import os
import re
import tempfile
from collections.abc import AsyncGenerator
from contextlib import aclosing
from pathlib import Path, PurePosixPath
from typing import TYPE_CHECKING, Any, Literal, TypedDict, cast
from urllib.parse import quote, unquote, urlsplit
from uuid import UUID

from fastapi.encoders import jsonable_encoder
from app.services.contracts import ToolArgumentsRejectedError, ToolCallRejectedError
from core.util import RichTextError, complete_io

if TYPE_CHECKING:
    from app.memory import SourceChronology

from .file_share_service import (
    describe_targets,
    resolve_resource_transport_with_service,
)
from .messenger_transport import MessengerFileTransport
from .resource_contracts import (
    MaterializedResource,
    ResourceCapability,
    ResourceContext,
    ResourceDescriptor,
    ResourceDeletionTransport,
    ResourceCollectionDeletionTransport,
    ResourceConditionalDeletionTransport,
    ResourceListing,
    ResourceListingTransport,
    ResourcePaginatedListingTransport,
    ResourceMetadataTransport,
    ResourceMutation,
    ResourceRelocationTransport,
    ResourceSchemeDescription,
    ResourceSearchHit,
    ResourceSearchResult,
    ResourceRead,
    EditorialResourceRead,
    ResourceTransfer,
)
from .resource_uri import (
    ResourceUri, ResourceUriError, ResourceValidationError,
    ResourceRevisionConflict, parse_resource_uri,
)
from .service_references import (
    normalize_destination_reference,
    normalize_source_reference,
    reference_filename,
)
from .transport import ByteRangeFileTransport, FileTransport, VersionedFileTransport, transfer, upload_file
from .file_contracts import FileResourceTransport, FileEntry
from .web_transport import PublicHttpsFileTransport
from .resource_observation import observe_operation
from .native_providers import NativeResourceProvider, NativeResourceRenamer, native_provider, native_descriptions, resolve_native_alias
from .process_provider import ProcessRunProvider
from .galaris_provider import galaris_avatar_file, is_agent_avatar_resource


def _resource_provider(reference: ResourceUri) -> NativeResourceProvider | ProcessRunProvider | None:
    if reference.scheme == "galaris" and reference.segments[:2] == ("processes", "runs") and (len(reference.segments) >= 3 or reference.is_collection):
        return ProcessRunProvider()
    return native_provider(reference.scheme)


_LIST_LIMIT = 500
_TEXT_READ_LIMIT = 50_000
_TEXT_WRITE_LIMIT = 500_000
_FILE_WRITE_LIMIT = 16_000_000
_BINARY_READ_LIMIT = 1_048_576
_SEARCH_SCAN_LIMIT = 500


class IncompleteResourceContent(ResourceValidationError):
    """A compacted history reference was supplied in place of content."""


class ResourceCreateConflict(FileExistsError):
    """A creation target already existed before the upload was attempted."""


class ResourceRenameRejected(ResourceValidationError, ToolArgumentsRejectedError):
    """The rename arguments were refused before any mutation."""


class _NativeCreationOptions(TypedDict, total=False):
    operation_id: UUID
    runtime: str


def require_complete_content(content: str | bytes) -> None:
    """Reject runtime history references before a provider can mutate anything."""
    payload = content.encode("utf-8") if isinstance(content, str) else content
    if re.search(rb"\[content omitted after execution: \d+ characters, sha256=[0-9a-f]{16,64}\]", payload):
        raise IncompleteResourceContent(
            "Content contains a history omission marker. Use file_read on the original URI "
            "and reread the target range with its current revision. Send the complete intended "
            "replacement for that range. No mutation was performed."
        )


_MUTABLE_FILE_CAPABILITIES: list[ResourceCapability] = [
    "append",
    "copy",
    "create",
    "delete",
    "edit",
    "info",
    "list",
    "move",
    "rename",
    "read",
    "search",
    "write",
]
_TRANSPORT_CAPABILITIES: list[ResourceCapability] = [
    "copy",
    "create",
    "info",
    "read",
    "write",
]
_NEXTCLOUD_CAPABILITIES = _MUTABLE_FILE_CAPABILITIES
_MEMORY_CAPABILITIES: list[ResourceCapability] = [
    "copy",
    "info",
    "read",
    "search",
]
_DOCUMENT_CAPABILITIES: list[ResourceCapability] = [
    "append",
    "copy",
    "edit",
    "info",
    "read",
    "search",
    "write",
]
_DOCUMENT_SCHEME_CAPABILITIES: list[ResourceCapability] = [
    "create",
    "delete",
    "list",
    "rename",
    *_DOCUMENT_CAPABILITIES,
]
_DOCUMENT_ATTACHMENT_CAPABILITIES: list[ResourceCapability] = [
    "copy",
    "info",
    "read",
]
_DOCUMENT_ATTACHMENT_COLLECTION_CAPABILITIES: list[ResourceCapability] = [
    "info",
    "list",
    "search",
]
_MESSENGER_CAPABILITIES: list[ResourceCapability] = [
    "copy",
    "info",
    "list",
    "read",
    "search",
    "write",
]
_WEB_CAPABILITIES: list[ResourceCapability] = ["copy", "info", "read"]
_GALARIS_CAPABILITIES: list[ResourceCapability] = [
    "copy",
    "info",
    "list",
    "read",
    "search",
    "create",
    "delete",
    "edit",
    "write",
]
_MAIL_CAPABILITIES: list[ResourceCapability] = ["copy", "info", "list", "read"]


def _transport_capabilities(service: str, entry: FileEntry) -> list[ResourceCapability]:
    from .bridges import find_bridge

    bridge = find_bridge(service)
    if service == "mail" or (bridge is not None and not bridge.writable):
        return ["info", "list"] if entry.is_dir else ["copy", "info", "read"]
    if service in {"nextcloud", "samba"}:
        if entry.is_dir:
            return ["create", "info", "list", "search", "move", "rename", "delete"] if entry.path.strip("/.") else ["create", "info", "list", "search"]
        return ["append", "copy", "delete", "edit", "info", "move", "rename", "read", "write"]
    return _TRANSPORT_CAPABILITIES


def _json_model(value: Any) -> str:
    return json.dumps(
        jsonable_encoder(value, exclude_none=True),
        ensure_ascii=False,
        default=str,
        indent=2,
    )


def _resource_name(reference: ResourceUri, fallback: str = "resource") -> str:
    locator = (
        urlsplit(str(reference)).path
        if reference.scheme in {"http", "https"}
        else reference.locator
    )
    name = PurePosixPath(unquote(locator.rstrip("/"))).name
    return name if name not in {"", ".", ".."} else fallback


def _https_descriptor(reference: ResourceUri, entry: FileEntry) -> ResourceDescriptor:
    return ResourceDescriptor(
        uri=str(reference),
        name=_resource_name(reference),
        media_type=entry.mime_type,
        size=entry.size,
        modified_at=entry.modified_at or None,
        capabilities=list(_WEB_CAPABILITIES),
    )


async def materialize_https_snapshot(
    reference: ResourceUri, destination: Path, *, max_bytes: int,
) -> ResourceDescriptor:
    async with asyncio.timeout(120):
        entry = await PublicHttpsFileTransport().download_snapshot(str(reference), destination, max_bytes=max_bytes)
    return _https_descriptor(reference, entry)


def _uri(scheme: str, locator: str, *, collection: bool = False) -> str:
    suffix = "/" if collection and locator and not locator.endswith("/") else ""
    encoded = quote(locator, safe="/!$&'()*+,-.;=@_~:")
    return str(parse_resource_uri(f"{scheme}://{encoded}{suffix}", allow_empty=True))


def _document_attachment_ids(
    reference: ResourceUri,
) -> tuple[UUID, UUID | None] | None:
    """Return document/attachment ids for the document attachment URI namespace."""

    if reference.scheme != "document":
        return None
    segments = reference.segments
    if len(segments) == 2 and segments[1] == "attachments":
        return UUID(segments[0]), None
    if len(segments) == 3 and segments[1] == "attachments":
        return UUID(segments[0]), UUID(segments[2])
    return None


def _attachment_capabilities(can_write: bool) -> list[ResourceCapability]:
    capabilities = list(_DOCUMENT_ATTACHMENT_CAPABILITIES)
    if can_write:
        capabilities.append("delete")
    return capabilities


def _attachment_collection_capabilities(
    can_write: bool,
) -> list[ResourceCapability]:
    capabilities = list(_DOCUMENT_ATTACHMENT_COLLECTION_CAPABILITIES)
    if can_write:
        capabilities.append("create")
    return capabilities


def _resource_read_from_bytes(
    reference: ResourceUri,
    content: bytes,
    *,
    media_type: str,
    start: int,
    limit: int,
) -> ResourceRead:
    textual = media_type.startswith("text/") or media_type in {
        "application/json",
        "application/xml",
    } or media_type.endswith(("+json", "+xml"))
    text_content: str | None = None
    if textual:
        try:
            text_content = content.decode("utf-8")
        except UnicodeDecodeError:
            textual = False
    if not textual:
        if len(content) > _BINARY_READ_LIMIT:
            raise ResourceValidationError(
                f"Binary resource is {len(content)} bytes; file_read can return base64 only "
                f"up to {_BINARY_READ_LIMIT} bytes. Pass its URI to a specialized "
                "tool, or copy it to console:// when console software must handle it."
            )
        return ResourceRead(
            uri=str(reference),
            content=base64.b64encode(content).decode("ascii"),
            encoding="base64",
            media_type=media_type,
            start=0,
            end=len(content),
            total=len(content),
        )
    assert text_content is not None
    bounded_start = min(start, len(text_content))
    end = min(len(text_content), bounded_start + limit)
    return ResourceRead(
        uri=str(reference),
        content=text_content[bounded_start:end],
        media_type=media_type,
        start=bounded_start,
        end=end,
        total=len(text_content),
        next_offset=end if end < len(text_content) else None,
    )


def preferred_local_resource_uri(ctx: ResourceContext, path: str) -> str:
    """Return the console URI for a run that explicitly owns a console."""

    if ctx.console_resource is None:
        raise RuntimeError(
            "No local filesystem is available; use a writable provider returned by "
            "file_schemes."
        )
    return _uri("console", path)


def _entry_descriptor(
    scheme: str,
    entry: FileEntry,
    *,
    capabilities: list[ResourceCapability] | None = None,
) -> ResourceDescriptor:
    return ResourceDescriptor(
        uri=_uri(scheme, entry.path, collection=entry.is_dir),
        name=entry.name if entry.name is not None else PurePosixPath(entry.path).name or entry.path,
        is_collection=entry.is_dir,
        media_type=entry.mime_type,
        size=None if entry.is_dir else entry.size,
        modified_at=entry.modified_at or None,
        checksum=entry.sha256 or None,
        etag=entry.etag,
        metadata=entry.metadata,
        capabilities=list(capabilities or _MUTABLE_FILE_CAPABILITIES),
    )


def _console_uri(path: str, *, collection: bool = False) -> str:
    """Return the canonical URI for a console-home-relative path."""

    normalized = "" if path in {"", "."} else path.strip("/")
    return _uri("console", normalized, collection=collection)


async def _console_transport(ctx: ResourceContext) -> FileResourceTransport:
    from app.console import ConsoleRunResource, build_run_resource

    resource = ctx.console_resource
    transport = (
        resource.files
        if isinstance(resource, ConsoleRunResource)
        else (await build_run_resource(ctx.agent_id)).files
    )
    return transport


def _as_int(value: object, *, default: int = 0) -> int:
    if isinstance(value, bool):
        return default
    if isinstance(value, int):
        return value
    if isinstance(value, str):
        try:
            return int(value)
        except ValueError:
            return default
    return default


def _as_optional_int(value: object) -> int | None:
    if value is None:
        return None
    return _as_int(value)


def _as_float(value: object) -> float | None:
    if isinstance(value, bool):
        return None
    if isinstance(value, (int, float)):
        return float(value)
    if isinstance(value, str):
        try:
            return float(value)
        except ValueError:
            return None
    return None


def _console_path(reference: ResourceUri, *, allow_root: bool = False) -> str:
    path = reference.decoded_locator.strip("/")
    if not path and not allow_root:
        raise ResourceUriError("console:// requires a file path.")
    return path or "."


async def _console_reference(
    ctx: ResourceContext,
    reference: ResourceUri,
) -> tuple[FileResourceTransport, str]:
    if reference.scheme != "console":
        raise ResourceUriError(f"{reference.scheme}:// is not the console provider.")
    transport = await _console_transport(ctx)
    path = await transport.normalize_resource_path(
        _console_path(reference, allow_root=True),
        allow_root=True,
    )
    return transport, path


async def read_bound_console_text(ctx: ResourceContext, uri: str, *, max_bytes: int) -> str:
    """Read a small UTF-8 file at its exact path in an already bound Console."""
    from app.console import ConsoleRunResource

    console = ctx.console_resource
    if not isinstance(console, ConsoleRunResource):
        raise PermissionError("A bound Console is required")
    _, path = await _console_reference(ctx, parse_resource_uri(uri))
    content = bytearray()
    async with aclosing(console.files.iter_bytes(path, require_exact_path=True)) as chunks:
        async for chunk in chunks:
            if len(content) + len(chunk) > max_bytes:
                raise ValueError("The Console text exceeds the byte limit")
            content.extend(chunk)
    if b"\x00" in content:
        raise ValueError("The Console file must contain text")
    return content.decode("utf-8")


async def _connected_transport(
    ctx: ResourceContext,
    reference: ResourceUri,
) -> tuple[FileTransport, str, str, str]:
    if reference.scheme == "http":
        raise ResourceUriError("http:// resources are disabled; use public HTTPS.")
    if reference.scheme == "https":
        return PublicHttpsFileTransport(), "https", str(reference), ""
    if reference.scheme == "image":
        raise ResourceUriError(
            "image:// is not a file provider; use the dedicated image tools."
        )
    if reference.scheme == "galaris":
        raise ResourceUriError(
            "galaris:// is a native provider, not a connected file service."
        )
    transport, service = await resolve_resource_transport_with_service(
        ctx.agent_id,
        reference.scheme,
        reference.decoded_locator,
        language=ctx.language,
    )
    from .resource_contracts import ResourceContextTransport
    if isinstance(transport, ResourceContextTransport):
        transport = transport.for_resource_context(ctx)
    if reference.is_collection and not reference.locator and isinstance(transport, ResourceListingTransport):
        return transport, service, "", ""
    source = normalize_source_reference(service, reference.decoded_locator)
    if isinstance(transport, MessengerFileTransport):
        transport = transport.for_work(ctx.work_id, reference.scheme)
    return transport, service, source.remote, source.target


async def _connected_destination_transport(
    ctx: ResourceContext,
    reference: ResourceUri,
    *,
    fallback_locator: str,
) -> tuple[FileTransport, str]:
    """Resolve a writable provider without imposing source-reference semantics."""

    if reference.scheme in {"http", "https"}:
        raise PermissionError(f"{reference.scheme}:// resources are read-only.")
    if reference.scheme == "image":
        raise ResourceUriError(
            "image:// is not a file provider; use the dedicated image tools."
        )
    if reference.scheme == "galaris":
        raise ResourceUriError(
            "galaris:// is a native provider, not a connected file service."
        )
    transport, service = await resolve_resource_transport_with_service(
        ctx.agent_id,
        reference.scheme,
        reference.decoded_locator or fallback_locator,
        language=ctx.language,
    )
    if isinstance(transport, MessengerFileTransport):
        transport = transport.for_work(ctx.work_id, reference.scheme)
    return transport, service


async def _transfer_source_name(
    ctx: ResourceContext,
    source: ResourceUri,
    *,
    fallback: str | None = None,
) -> str:
    """Return the provider-visible source filename for a collection destination."""

    # Public HTTPS filenames come from the URL, including when HEAD is unavailable.
    name = _resource_name(source) if source.scheme == "https" else (await resource_info(ctx, source)).name
    return reference_filename(name, fallback or _resource_name(source, "resource.bin"))


async def _existing_destination_is_collection(
    ctx: ResourceContext,
    destination: ResourceUri,
) -> bool:
    """Detect an existing collection even when the caller omitted the trailing slash."""

    if destination.is_collection:
        return True
    if destination.scheme == "console":
        transport, path = await _console_reference(ctx, destination)
        try:
            entry = await transport.file_info(path, include_sha256=False)
        except FileNotFoundError:
            return False
        return entry.is_dir
    if destination.scheme == "galaris":
        segments = destination.segments
        # Accept the common model shorthand for the root of one editable skill package.
        return len(segments) == 2 and segments[0] == "skill"
    if destination.scheme in {"document", "memory", "http", "https"}:
        return False
    transport, service = await _connected_destination_transport(
        ctx,
        destination,
        fallback_locator="destination-placeholder",
    )
    if isinstance(transport, ResourceMetadataTransport):
        try:
            entry = await transport.resource_info(
                destination.decoded_locator,
                include_sha256=False,
            )
        except FileNotFoundError:
            pass
        else:
            return entry.is_dir
    segments = destination.segments
    if service in {"affine", "image", "messenger"}:
        return len(segments) == 1
    return False


async def _resolve_transfer_destination(
    ctx: ResourceContext,
    source: ResourceUri,
    destination: ResourceUri,
) -> ResourceUri:
    """Complete an existing collection destination with the source filename."""

    if destination.is_collection or not await _existing_destination_is_collection(
        ctx, destination
    ):
        return destination
    source_name = await _transfer_source_name(ctx, source)
    locator = "/".join(
        part
        for part in (destination.decoded_locator.rstrip("/"), source_name)
        if part
    )
    return parse_resource_uri(_uri(destination.scheme, locator))


def _canonical_created_locator(
    scheme: str,
    service: str,
    location: str,
    *,
    target: str,
    filename: str,
) -> str:
    if service == "messenger":
        return location.removeprefix("messenger:").strip("/")
    if service == "affine":
        key = unquote(urlsplit(location).path.rstrip("/").rsplit("/", 1)[-1])
        return f"{target.strip('/')}/{key}"
    return location.strip("/") or f"{target.strip('/')}/{filename}".strip("/")


async def list_schemes(ctx: ResourceContext) -> list[ResourceSchemeDescription]:
    """Describe native and connected resource schemes for an agent."""

    galaris_capabilities = list(_GALARIS_CAPABILITIES)
    if ctx.skill_management:
        galaris_capabilities.extend(("append", "move"))
    schemes = [*native_descriptions(),
        ResourceSchemeDescription(
            scheme="file", label="Galaris managed file", example="file://<uuid>",
            capabilities=["create", "info", "list", "read", "copy"], native=True,
        ),
        ResourceSchemeDescription(
            scheme="https",
            label="Public HTTPS resource",
            example="https://example.org/files/report.pdf",
            capabilities=list(_WEB_CAPABILITIES),
            native=True,
        ),
        ResourceSchemeDescription(
            scheme="memory",
            label="Galaris memory",
            example="memory://<uuid>",
            capabilities=list(_MEMORY_CAPABILITIES),
            native=True,
        ),
        ResourceSchemeDescription(
            scheme="document",
            label="Galaris document",
            example="document://<uuid>",
            capabilities=list(_DOCUMENT_SCHEME_CAPABILITIES),
            native=True,
        ),
        ResourceSchemeDescription(
            scheme="galaris",
            label="Galaris business resources",
            example="galaris://work/<uuid>",
            capabilities=galaris_capabilities,
            native=True,
        ),
    ]
    if ctx.console_resource is not None:
        from .file_share_service import effective_file_indexing_mode

        console_mode = await effective_file_indexing_mode(ctx.agent_id, "console")
        console_indexing = "known_uris" if console_mode == "known_uris" else "excluded"
        schemes.append(
            ResourceSchemeDescription(
                scheme="console",
                file_indexing_mode=console_indexing,
                label="Local files (SSH console home)",
                example="console://reports/result.pdf",
                capabilities=list(_MUTABLE_FILE_CAPABILITIES),
                native=True,
            )
        )
    targets = await describe_targets(ctx.agent_id, language=ctx.language)
    for target in targets:
        scheme = target["code"]
        capabilities: list[ResourceCapability] = []
        if bool(target["has_file_share"]):
            capabilities.extend(
                _MAIL_CAPABILITIES
                if target["service"] == "mail" or not target.get("file_share_writable", True)
                else (
                    _NEXTCLOUD_CAPABILITIES
                    if target["service"] in {"nextcloud", "samba"}
                    else _TRANSPORT_CAPABILITIES
                )
            )
        if bool(target["has_messenger"]):
            capabilities.extend(_MESSENGER_CAPABILITIES)
        capabilities = list(dict.fromkeys(capabilities))
        example = (
            f"{scheme}://<room-id>/<attachment-id>"
            if bool(target["has_messenger"]) and not bool(target["has_file_share"])
            else (
                f"{scheme}://attachment/<message-ref>/<part-id>/file.ext"
                if target["service"] == "mail"
                else f"{scheme}://path/file.ext"
            )
        )
        if target["service"] == "affine":
            example = f"{scheme}://<workspace-id>/<blob-key>"
        schemes.append(
            ResourceSchemeDescription(
                scheme=scheme,
                file_indexing_mode=target.get("file_indexing_mode", "excluded"),
                label=target["label"],
                example=example,
                capabilities=capabilities,
                native=False,
                root_listable=bool(target["has_file_share"]),
                recommended_listing_limit=500 if target["has_file_share"] and target["service"] == "samba" else None,
            )
        )
    for item in schemes:
        if item.native:
            item.label_code = f"scheme_{item.scheme}"
    unique = {item.scheme: item for item in schemes}
    return [unique[scheme] for scheme in sorted(unique)]


async def resource_accessible(
    ctx: ResourceContext, uri: object, capability: ResourceCapability, *alternatives: ResourceCapability,
) -> bool:
    """Check whether the current descriptor offers any requested capability."""
    from app.memory import MemoryNotFoundError, MemoryPermissionError
    from app.document import DocumentNotFoundError, DocumentPermissionError
    try:
        available = (await resource_info(ctx, uri)).capabilities
        return capability in available or any(other in available for other in alternatives)
    except (PermissionError, FileNotFoundError, MemoryNotFoundError, MemoryPermissionError, DocumentNotFoundError, DocumentPermissionError):
        return False


async def require_document_source_scope(ctx: ResourceContext, uri: str) -> ResourceUri:
    """Apply Document tool scope to native sources, including their attachments and aliases."""
    from app.document.facade import require_document_tool_scope

    reference = await resolve_native_alias(ctx, parse_resource_uri(uri))
    identity = UUID(reference.segments[0]) if reference.scheme in {"data", "document"} and reference.segments else None
    await require_document_tool_scope(ctx.agent_id, identity)
    return reference


@observe_operation
async def resource_info(
    ctx: ResourceContext,
    uri: object,
    *,
    include_checksum: bool = False,
    revision: int | None = None,
) -> ResourceDescriptor:
    reference = parse_resource_uri(uri, allow_empty=revision is None)
    if revision is not None:
        identity = _revision_identity(reference, revision)
        from app.document.facade import describe_file_resource

        historical = await describe_file_resource(identity, agent_id=ctx.agent_id, expected_kind="document", revision=revision)
        return ResourceDescriptor(uri=str(reference), name=str(historical["filename"] or historical["title"]),
            media_type=str(historical["media_type"]), size=_as_int(historical["size"]), revision=revision,
            checksum=str(historical["checksum"]), capabilities=["info", "read"])
    reference = await resolve_native_alias(ctx, reference)
    from .document_folders import is_document_folder, folder_info
    if is_document_folder(reference):
        return await folder_info(ctx, reference)
    if provider := _resource_provider(reference):
        return await provider.info(ctx, reference, include_checksum=include_checksum)
    if reference.scheme == "file":
        from .managed_files import managed_file_info

        if not reference.locator:
            return ResourceDescriptor(uri="file://", name="files", label_code="scheme_file", is_collection=True,
                media_type="inode/directory", capabilities=["create", "info", "list"])
        return await managed_file_info(ctx, UUID(reference.locator))
    if reference.scheme == "galaris":
        from .galaris_provider import galaris_resource_info

        return await galaris_resource_info(ctx, reference)
    if reference.scheme == "console":
        transport, path = await _console_reference(ctx, reference)
        entry = await transport.file_info(path, include_sha256=include_checksum)
        descriptor = _entry_descriptor(reference.scheme, entry)
        descriptor.uri = _console_uri(entry.path, collection=entry.is_dir)
        return descriptor
    attachment_ids = _document_attachment_ids(reference)
    if attachment_ids is not None:
        from app.document import describe_document_attachment_file_resource, list_document_attachment_file_resources

        document_id, attachment_id = attachment_ids
        if attachment_id is None:
            data = await list_document_attachment_file_resources(
                document_id,
                agent_id=ctx.agent_id,
            )
            return ResourceDescriptor(
                uri=_uri(
                    "document",
                    f"{document_id}/attachments",
                    collection=True,
                ),
                name="attachments",
                label_code="collection_attachments",
                is_collection=True,
                media_type="inode/directory",
                capabilities=_attachment_collection_capabilities(
                    bool(data["can_write"])
                ),
                metadata={"document_id": str(document_id)},
            )
        data = await describe_document_attachment_file_resource(
            document_id,
            attachment_id,
            agent_id=ctx.agent_id,
        )
        return ResourceDescriptor(
            uri=str(reference),
            name=str(data["name"]),
            media_type=str(data["media_type"]),
            size=_as_int(data["size_bytes"]),
            modified_at=str(data["created_at"]),
            capabilities=_attachment_capabilities(bool(data["can_write"])),
            metadata={
                "document_id": str(document_id),
                "attachment_id": str(attachment_id),
                "memory_item_id": data.get("memory_item_id"),
            },
        )
    if (
        reference.scheme in {"memory", "document"}
        and _document_attachment_ids(reference) is None
    ):
        if reference.scheme == "document":
            from app.document.facade import describe_file_resource as describe_document
            data = await describe_document(UUID(reference.locator), agent_id=ctx.agent_id, expected_kind="document")
        else:
            from app.memory import describe_file_resource
            data = await describe_file_resource(UUID(reference.locator), agent_id=ctx.agent_id, expected_kind="memory",
                                                conversation_turn=ctx.conversation_turn)
        capabilities = (
            list(_DOCUMENT_CAPABILITIES)
            if reference.scheme == "document" and bool(data["can_write"])
            else list(_MEMORY_CAPABILITIES)
        )
        if reference.scheme == "document" and data.get("can_rename"):
            capabilities.append("rename")
        return ResourceDescriptor(
            uri=str(reference),
            name=str(data["title"] if reference.scheme == "document" else data["filename"] or data["title"]),
            media_type=str(data["media_type"]),
            size=_as_int(data["size"]),
            modified_at=cast(str | None, data["updated_at"]),
            revision=_as_int(data["revision"]),
            lock_version=_as_optional_int(data.get("lock_version")),
            checksum=str(data["checksum"]) if include_checksum else None,
            capabilities=capabilities,
            metadata=cast(dict[str, Any], data["metadata"]),
        )
    transport, service, remote, target = await _connected_transport(ctx, reference)
    if isinstance(transport, MessengerFileTransport):
        resource = await transport.describe_attachment_resource(target, remote)
        attachment = resource.attachment
        return ResourceDescriptor(
            uri=_uri(
                reference.scheme,
                f"{resource.room_locator}/{attachment.id}",
            ),
            name=attachment.name,
            media_type=attachment.mime_type or "application/octet-stream",
            size=attachment.size_bytes,
            capabilities=list(_MESSENGER_CAPABILITIES),
        )
    if isinstance(transport, ResourceMetadataTransport):
        entry = await transport.resource_info(
            str(reference)
            if reference.scheme == "https"
            else reference.decoded_locator,
            include_sha256=include_checksum,
        )
        if reference.scheme == "https":
            return _https_descriptor(reference, entry)
        descriptor = _entry_descriptor(
            reference.scheme,
            entry,
            capabilities=_transport_capabilities(service, entry),
        )
        if service == "affine" and not PurePosixPath(descriptor.name).suffix:
            descriptor.name += mimetypes.guess_extension(entry.mime_type) or ""
        return descriptor
    return ResourceDescriptor(
        uri=str(reference),
        name=_resource_name(reference),
        media_type=mimetypes.guess_type(_resource_name(reference))[0]
        or "application/octet-stream",
        capabilities=_transport_capabilities(service, FileEntry(path=reference.decoded_locator, is_dir=False)),
    )


@observe_operation
async def resource_list(
    ctx: ResourceContext,
    uri: object,
    *,
    recursive: bool = False,
    max_entries: int = 100,
    cursor: str | None = None,
) -> ResourceListing:
    reference = await resolve_native_alias(ctx, parse_resource_uri(uri, allow_empty=True))
    from .document_folders import is_document_folder, folder_list
    if is_document_folder(reference) or reference.scheme == "document" and not reference.locator:
        return await folder_list(ctx, reference, limit=max(1, min(max_entries, _LIST_LIMIT)), cursor=cursor,
            navigation=not is_document_folder(reference) or len(reference.segments) == 2)
    if provider := _resource_provider(reference):
        return await provider.list(ctx, reference, recursive=recursive, max_entries=max_entries, cursor=cursor)
    limit = max(1, min(max_entries, _LIST_LIMIT))
    if reference.scheme == "file":
        from .managed_files import list_managed_files

        if reference.locator:
            raise NotADirectoryError(str(reference))
        return await list_managed_files(ctx, limit=limit, cursor=cursor)
    if reference.scheme == "galaris":
        from .galaris_provider import galaris_resource_list

        return await galaris_resource_list(
            ctx,
            reference,
            max_entries=limit,
            cursor=cursor,
        )
    if reference.scheme == "console":
        transport, path = await _console_reference(ctx, reference)
        if isinstance(transport, ResourcePaginatedListingTransport):
            listing = await transport.resource_list_page(path, recursive=recursive, limit=limit, cursor=cursor)
        else:
            if cursor:
                raise NotImplementedError(f"{reference.scheme}:// does not expose paginated listing cursors.")
            listing = await transport.file_list(path, recursive=recursive, limit=limit)
        entries: list[ResourceDescriptor] = []
        for entry in listing.entries:
            descriptor = _entry_descriptor(reference.scheme, entry)
            descriptor.uri = _console_uri(entry.path, collection=entry.is_dir)
            entries.append(descriptor)
        return ResourceListing(
            uri=_console_uri(listing.path, collection=reference.is_collection),
            entries=entries,
            truncated=listing.truncated,
            next_cursor=listing.next_cursor,
        )
    attachment_ids = _document_attachment_ids(reference)
    if attachment_ids is not None:
        from app.document import list_document_attachment_file_resources

        document_id, attachment_id = attachment_ids
        if attachment_id is not None:
            raise NotADirectoryError(str(reference))
        data = await list_document_attachment_file_resources(
            document_id,
            agent_id=ctx.agent_id,
        )
        offset = max(0, int(cursor or "0"))
        attachments = cast(list[dict[str, object]], data["attachments"])
        can_write = bool(data["can_write"])
        entries = [ResourceDescriptor(
            uri=_uri("document", f"{document_id}/attachments/{attachment['id']}"),
            name=str(attachment["name"]), media_type=str(attachment["media_type"]),
            size=_as_int(attachment["size_bytes"]), modified_at=str(attachment["created_at"]),
            capabilities=_attachment_capabilities(can_write), metadata={
                "document_id": str(document_id), "attachment_id": str(attachment["id"]),
                "memory_item_id": attachment.get("memory_item_id"),
            }) for attachment in attachments]
        page = entries[offset : offset + limit]
        return ResourceListing(
            uri=_uri(
                "document",
                f"{document_id}/attachments",
                collection=True,
            ),
            entries=page,
            truncated=offset + len(page) < len(entries),
            next_cursor=(
                str(offset + len(page))
                if offset + len(page) < len(entries)
                else None
            ),
        )
    if (
        reference.scheme in {"memory", "document"}
        and _document_attachment_ids(reference) is None
    ):
        if reference.scheme == "document":
            from app.document.facade import search_file_resources
        else:
            from app.memory import search_file_resources

        page_offset = max(0, int(cursor or "0"))
        data = await search_file_resources(
            agent_id=ctx.agent_id,
            work_id=ctx.work_id,
            conversation_turn=ctx.conversation_turn,
            expected_kind=cast(
                Literal["memory", "document"], reference.scheme
            ),
            query="",
            mode="name",
            limit=limit,
            offset=page_offset,
        )
        entries = [
            ResourceDescriptor(
                uri=_uri(reference.scheme, str(item["id"])),
                name=str(item["title"] if reference.scheme == "document" else item["filename"] or item["title"]),
                media_type=str(item["media_type"]),
                size=_as_int(item["size"]),
                modified_at=cast(str | None, item["updated_at"]),
                revision=_as_int(item["revision"]),
                checksum=str(item["checksum"]),
                capabilities=(
                    list(_DOCUMENT_CAPABILITIES)
                    if reference.scheme == "document" and bool(item["can_write"])
                    else list(_MEMORY_CAPABILITIES)
                ),
                metadata=cast(dict[str, Any], item["metadata"]),
            )
            for item in cast(list[dict[str, object]], data["hits"])
        ]
        return ResourceListing(
            uri=str(reference),
            entries=entries,
            truncated=bool(data["has_more"]),
            next_cursor=(
                str(data["next_offset"])
                if data["next_offset"] is not None
                else None
            ),
        )
    messenger_probe = ResourceUri(
        reference.scheme,
        f"{reference.locator.rstrip('/')}/placeholder".lstrip("/"),
    )
    transport, service, _remote, _target = await _connected_transport(
        ctx,
        messenger_probe,
    )
    if isinstance(transport, MessengerFileTransport):
        if cursor:
            raise NotImplementedError(
                f"{reference.scheme}:// Messenger resources do not expose paginated "
                "listing cursors."
            )
        segments = reference.segments
        if len(segments) != 1:
            raise ResourceUriError(
                f"List {reference.scheme}://<room>/ to enumerate attachments."
            )
        resources = await transport.list_attachment_resources(
            segments[0], limit=limit + 1
        )
        room_locator = resources[0].room_locator if resources else segments[0]
        return ResourceListing(
            uri=_uri(reference.scheme, room_locator, collection=True),
            entries=[
                ResourceDescriptor(
                    uri=_uri(
                        reference.scheme,
                        f"{resource.room_locator}/{resource.attachment.id}",
                    ),
                    name=resource.attachment.name,
                    media_type=(
                        resource.attachment.mime_type or "application/octet-stream"
                    ),
                    size=resource.attachment.size_bytes,
                    capabilities=list(_MESSENGER_CAPABILITIES),
                )
                for resource in resources[:limit]
            ],
            truncated=len(resources) > limit,
        )
    if not isinstance(transport, ResourceListingTransport):
        raise NotImplementedError(f"{reference.scheme}:// does not support listing.")
    if isinstance(transport, ResourcePaginatedListingTransport):
        listing = await transport.resource_list_page(reference.decoded_locator, recursive=recursive, limit=limit, cursor=cursor)
    elif cursor:
        raise NotImplementedError(
            f"{reference.scheme}:// does not expose paginated listing cursors."
        )
    else:
        listing = await transport.resource_list(reference.decoded_locator, recursive=recursive, limit=limit)
    return ResourceListing(
        uri=str(reference),
        ancestors=[_entry_descriptor(reference.scheme, entry, capabilities=_transport_capabilities(service, entry)) for entry in listing.ancestors],
        entries=[
            _entry_descriptor(
                reference.scheme,
                entry,
                capabilities=_transport_capabilities(service, entry),
            )
            for entry in listing.entries
        ],
        truncated=listing.truncated,
        next_cursor=listing.next_cursor,
    )


async def resource_supports_byte_ranges(ctx: ResourceContext, uri: object) -> bool:
    reference = await resolve_native_alias(ctx, parse_resource_uri(uri))
    if reference.scheme == "file":
        return True
    if reference.scheme == "console":
        transport, _path = await _console_reference(ctx, reference)
        return isinstance(transport, ByteRangeFileTransport)
    if _resource_provider(reference) or reference.scheme in {"galaris", "memory", "document"}:
        return False
    connected, _service, _remote, _target = await _connected_transport(ctx, reference)
    return isinstance(connected, ByteRangeFileTransport)


async def resource_byte_range(ctx: ResourceContext, uri: object, *, offset: int, length: int) -> AsyncGenerator[bytes]:
    """Read an authorized range with bounded memory and close on interruption."""
    if offset < 0 or length <= 0:
        raise ValueError("Invalid resource byte range")
    reference = await resolve_native_alias(ctx, parse_resource_uri(uri))
    descriptor = await resource_info(ctx, reference)
    if descriptor.is_collection or "read" not in descriptor.capabilities:
        raise PermissionError("Resource is not readable")
    if reference.scheme == "file":
        from core.storage import file_path
        with file_path(UUID(reference.locator)).open("rb") as source:
            await complete_io(source.seek, offset)
            remaining = length
            while remaining:
                chunk = await complete_io(source.read, min(64 * 1024, remaining))
                if not chunk:
                    raise OSError("File was truncated during playback")
                remaining -= len(chunk)
                yield chunk
        return
    if reference.scheme == "console":
        transport, remote = await _console_reference(ctx, reference)
        target = ""
    else:
        transport, _service, remote, target = await _connected_transport(ctx, reference)
    if not isinstance(transport, ByteRangeFileTransport):
        raise NotImplementedError("Provider does not support byte ranges")
    remaining = length
    async with aclosing(transport.iter_range(remote, offset=offset, length=length, target=target)) as chunks:
        async for chunk in chunks:
            if len(chunk) > remaining:
                raise OSError("Provider exceeded the requested byte range")
            remaining -= len(chunk)
            yield chunk
    if remaining:
        raise OSError("Provider truncated the requested byte range")


async def materialize_resource(
    ctx: ResourceContext,
    uri: object,
    destination: Path,
    *,
    max_bytes: int,
    timeout_seconds: float = 120,
    revision: int | None = None,
) -> MaterializedResource:
    if max_bytes <= 0:
        raise ValueError("max_bytes must be positive")
    async with asyncio.timeout(timeout_seconds):
        if revision is not None:
            return await _materialize_revision(ctx, uri, revision, destination, max_bytes=max_bytes)
        return await _materialize_resource(ctx, uri, destination, max_bytes=max_bytes)


def _revision_identity(reference: ResourceUri, revision: int) -> UUID:
    if reference.scheme != "document" or "/" in reference.locator or revision < 1:
        raise ResourceValidationError("A revision requires an exact document:// URI and a positive revision")
    return UUID(reference.locator)


async def _materialize_revision(ctx: ResourceContext, uri: object, revision: int, destination: Path,
                                *, max_bytes: int) -> MaterializedResource:
    from app.document import document_source

    reference = parse_resource_uri(uri)
    identity = _revision_identity(reference, revision)
    descriptor = await resource_info(ctx, reference, revision=revision)
    if descriptor.size is None or descriptor.size > max_bytes:
        raise ResourceValidationError(f"Resource exceeds the {max_bytes}-byte materialization limit")
    content, media_type = await document_source(identity, ctx.agent_id, revision=revision)
    if hashlib.sha256(content).hexdigest() != descriptor.checksum:
        raise ResourceValidationError("The requested document revision changed while materializing")
    destination.parent.mkdir(parents=True, exist_ok=True)
    try:
        await complete_io(destination.write_bytes, content)
    except BaseException:
        destination.unlink(missing_ok=True)
        raise
    return MaterializedResource(uri=str(reference), name=descriptor.name, media_type=media_type, size=len(content))


async def _materialize_resource(
    ctx: ResourceContext, uri: object, destination: Path, *, max_bytes: int,
) -> MaterializedResource:
    """Copy an authorized resource to a server-owned path with an explicit byte limit."""

    reference = await resolve_native_alias(ctx, parse_resource_uri(uri))
    if provider := _resource_provider(reference):
        return await provider.materialize(ctx, reference, destination, max_bytes=max_bytes)
    descriptor = await resource_info(ctx, reference)
    if descriptor.is_collection:
        raise IsADirectoryError(str(reference))
    if descriptor.size is not None and descriptor.size > max_bytes:
        raise ValueError(f"Resource exceeds the {max_bytes}-byte materialization limit")

    destination.parent.mkdir(parents=True, exist_ok=True)
    try:
        if reference.scheme == "file":
            from core.storage import file_path
            from core.util import copy_download

            async def chunks():
                with file_path(UUID(reference.locator)).open("rb") as incoming:
                    while chunk := await complete_io(incoming.read, 64 * 1024):
                        yield chunk

            size = await copy_download(chunks(), destination, max_bytes=max_bytes)
        elif is_agent_avatar_resource(reference):
            descriptor, content = await galaris_avatar_file(ctx, reference)
            if len(content) > max_bytes:
                raise ValueError(f"Resource exceeds the {max_bytes}-byte materialization limit")
            destination.write_bytes(content)
            size = len(content)
        elif reference.scheme == "galaris" and reference.decoded_locator.startswith("skill/"):
            from .galaris_provider import galaris_skill_file_bytes

            content = await galaris_skill_file_bytes(ctx, reference)
            if len(content) > max_bytes:
                raise ValueError(
                    f"Resource exceeds the {max_bytes}-byte materialization limit"
                )
            destination.write_bytes(content)
            size = len(content)
        elif (attachment_ids := _document_attachment_ids(reference)) is not None:
            document_id, attachment_id = attachment_ids
            if attachment_id is None:
                raise IsADirectoryError(str(reference))
            from app.document import read_document_attachment_file_resource

            _metadata, content = await read_document_attachment_file_resource(
                document_id,
                attachment_id,
                agent_id=ctx.agent_id,
            )
            if len(content) > max_bytes:
                raise ValueError(
                    f"Resource exceeds the {max_bytes}-byte materialization limit"
                )
            destination.write_bytes(content)
            size = len(content)
        elif reference.scheme in {"memory", "document", "galaris"}:
            offset = 0
            size = 0
            with destination.open("wb") as output:
                while True:
                    page = await resource_read(ctx, reference, offset=offset, max_chars=50_000)
                    if page.encoding == "base64":
                        if offset:
                            raise RuntimeError("Binary resource pagination is not supported.")
                        chunk = base64.b64decode(page.content, validate=True)
                    else:
                        chunk = page.content.encode("utf-8")
                    if len(chunk) > max_bytes - size:
                        raise ValueError(f"Resource exceeds the {max_bytes}-byte materialization limit")
                    output.write(chunk)
                    size += len(chunk)
                    if page.next_offset is None:
                        break
                    if page.next_offset <= offset:
                        raise RuntimeError("Resource pagination did not advance.")
                    offset = page.next_offset
        else:
            if reference.scheme == "console":
                rich_transport, remote = await _console_reference(ctx, reference)
                transport = cast(FileTransport, rich_transport)
                target = ""
            else:
                transport, _service, remote, target = await _connected_transport(
                    ctx, reference
                )
            size = await transport.download_to(remote, destination, target=target, max_bytes=max_bytes)
            actual_size = destination.stat().st_size
            if size != actual_size:
                size = actual_size
            if size > max_bytes:
                raise ValueError(
                    f"Resource exceeds the {max_bytes}-byte materialization limit"
                )
    except BaseException:
        destination.unlink(missing_ok=True)
        raise
    return MaterializedResource(
        uri=str(reference),
        name=descriptor.name or _resource_name(reference),
        media_type=descriptor.media_type,
        size=size,
    )


@observe_operation
async def resource_read(
    ctx: ResourceContext,
    uri: object,
    *,
    offset: int = 0,
    max_chars: int = 20_000,
    revision: int | None = None,
    selector: str | None = None,
) -> ResourceRead:
    """Read UTF-8 text by page, or return a small binary resource as base64."""

    reference = parse_resource_uri(uri)
    if revision is None:
        reference = await resolve_native_alias(ctx, reference)
    else:
        _revision_identity(reference, revision)
    from .document_folders import is_document_folder, folder_read
    process_run = (reference.scheme == "galaris" and reference.segments[:2] == ("processes", "runs")
                   and len(reference.segments) == 3 and not reference.is_collection)
    if selector is not None and not process_run and (
        reference.scheme != "document" or reference.is_collection or is_document_folder(reference)
        or _document_attachment_ids(reference) is not None
    ):
        raise ResourceValidationError("This resource does not support selected reads.")
    if is_document_folder(reference):
        return await folder_read(ctx, reference, offset=offset)
    if provider := _resource_provider(reference):
        if process_run:
            return await provider.read(ctx, reference, offset=offset, max_chars=max_chars, selector=selector)
        return await provider.read(ctx, reference, offset=offset, max_chars=max_chars)
    start = max(0, offset)
    limit = max(1, min(max_chars, 2_000_000 if reference.scheme in {"memory", "document"} else _TEXT_READ_LIMIT))
    if reference.scheme == "file":
        from core.storage import file_path

        descriptor = await resource_info(ctx, reference)
        # file_read stays bounded; large bytes use streaming materialization/copy.
        if descriptor.size is not None and descriptor.size > _FILE_WRITE_LIMIT:
            raise ResourceValidationError("Use file_copy or a specialized tool for this large managed file")
        content = await complete_io(file_path(UUID(reference.locator)).read_bytes)
        return _resource_read_from_bytes(reference, content, media_type=descriptor.media_type or "application/octet-stream", start=start, limit=limit)
    if reference.scheme == "galaris":
        from .galaris_provider import galaris_resource_read

        if is_agent_avatar_resource(reference):
            descriptor, content = await galaris_avatar_file(ctx, reference)
            return _resource_read_from_bytes(reference, content, media_type=descriptor.media_type, start=start, limit=limit)
        result = await galaris_resource_read(
            ctx,
            reference,
            offset=start,
            max_chars=limit,
        )
        return result
    attachment_ids = _document_attachment_ids(reference)
    if attachment_ids is not None:
        document_id, attachment_id = attachment_ids
        if attachment_id is None:
            raise IsADirectoryError(str(reference))
        from app.document import read_document_attachment_file_resource

        metadata, content = await read_document_attachment_file_resource(
            document_id,
            attachment_id,
            agent_id=ctx.agent_id,
        )
        return _resource_read_from_bytes(
            reference,
            content,
            media_type=str(metadata["media_type"]),
            start=start,
            limit=limit,
        )
    if reference.scheme in {"memory", "document"}:
        if reference.scheme == "document":
            from app.document.facade import read_file_resource_text
            data = await read_file_resource_text(UUID(reference.locator), agent_id=ctx.agent_id,
                work_id=ctx.work_id, expected_kind="document", offset=start, max_chars=limit, revision=revision,
                selector=selector)
        else:
            from app.memory import read_file_resource_text
            data = await read_file_resource_text(UUID(reference.locator), agent_id=ctx.agent_id,
                work_id=ctx.work_id, expected_kind="memory", offset=start, max_chars=limit,
                conversation_turn=ctx.conversation_turn)
        values = dict(
            uri=str(reference), content=str(data.get("content") or ""),
            encoding=str(data.get("encoding") or "utf-8"),
            media_type=str(data.get("media_type") or "text/plain"),
            start=_as_int(data.get("start")), end=_as_int(data.get("end")),
            total=_as_int(data.get("total")), next_offset=_as_optional_int(data.get("next_offset")),
            revision=_as_optional_int(data.get("revision")),
            selector=selector,
        )
        if selector is None and data.get("media_type") == "text/html":
            return EditorialResourceRead.model_validate({**values, "content_profile": data.get("content_profile", "rich-text"), "blocks": data.get("blocks", [])})
        return ResourceRead.model_validate(values)

    affine_media_type: str | None = None
    if reference.scheme == "console":
        rich_transport, remote = await _console_reference(ctx, reference)
        transport = cast(FileTransport, rich_transport)
        target = ""
        result_uri = _console_uri(remote)
    else:
        transport, _service, remote, target = await _connected_transport(ctx, reference)
        result_uri = str(reference)
        if _service == "affine":
            affine_media_type = (await resource_info(ctx, reference)).media_type
    fd, temporary_name = tempfile.mkstemp(prefix="galaris_resource_read_")
    os.close(fd)
    temporary = Path(temporary_name)
    text: str | None = None
    etag: str | None = None
    try:
        if isinstance(transport, VersionedFileTransport):
            downloaded = await transport.download_versioned(remote, temporary, max_bytes=_FILE_WRITE_LIMIT)
            etag = downloaded.etag
        else:
            await transport.download_to(remote, temporary, target=target)
        size = temporary.stat().st_size
        with temporary.open("rb") as stream:
            sample = stream.read(8192)
        guessed_media_type = affine_media_type or mimetypes.guess_type(_resource_name(reference))[0]
        explicitly_textual = bool(
            guessed_media_type
            and (
                guessed_media_type.startswith("text/")
                or guessed_media_type
                in {"application/json", "application/xml", "application/javascript"}
                or guessed_media_type.endswith(("+json", "+xml"))
            )
        )
        is_binary = bool(guessed_media_type and not explicitly_textual) or b"\x00" in sample
        if not is_binary:
            try:
                text = await complete_io(temporary.read_text, encoding="utf-8", newline="")
            except UnicodeDecodeError:
                is_binary = True
        media_type = guessed_media_type or (
            "application/octet-stream" if is_binary else "text/plain"
        )
        if is_binary:
            if size > _BINARY_READ_LIMIT:
                raise ResourceValidationError(
                    f"Binary resource is {size} bytes; file_read can return base64 only "
                    f"up to {_BINARY_READ_LIMIT} bytes. Pass its URI to a specialized "
                    "tool, or copy it to console:// when console software must handle it."
                )
            raw = temporary.read_bytes()
            return ResourceRead(
                uri=result_uri,
                content=base64.b64encode(raw).decode("ascii"),
                encoding="base64",
                media_type=media_type,
                start=0,
                end=len(raw),
                total=len(raw),
                etag=etag,
            )
    finally:
        temporary.unlink(missing_ok=True)
    if text is None:
        raise RuntimeError("Resource content detection did not produce readable text.")
    start = min(start, len(text))
    end = min(len(text), start + limit)
    return ResourceRead(
        uri=result_uri,
        content=text[start:end],
        media_type=media_type,
        start=start,
        end=end,
        total=len(text),
        next_offset=end if end < len(text) else None,
        etag=etag,
    )


@observe_operation
async def resource_write_text(
    ctx: ResourceContext,
    uri: object,
    content: str,
    *,
    overwrite: bool = False,
) -> ResourceMutation:
    require_complete_content(content)
    return await _write_complete_text(ctx, uri, content, overwrite=overwrite)


async def _write_complete_text(
    ctx: ResourceContext, uri: object, content: str, *, overwrite: bool = False,
) -> ResourceMutation:
    """Write full provider content, including literal history markers in copies."""
    if len(content) > _TEXT_WRITE_LIMIT:
        raise ValueError(f"Text content exceeds {_TEXT_WRITE_LIMIT} characters.")
    reference = await resolve_native_alias(ctx, parse_resource_uri(uri))
    if provider := _resource_provider(reference):
        if not overwrite:
            raise FileExistsError("Replacement must be explicit")
        current = await provider.info(ctx, reference)
        return await provider.write(ctx, reference, content.encode("utf-8"), expected_revision=current.revision)
    if reference.scheme == "console":
        transport, path = await _console_reference(ctx, reference)
        result = await transport.file_write_text(path, content, overwrite=overwrite)
        return ResourceMutation(
            uri=_console_uri(result.path),
            operation="write",
            state=result.state,
            size=result.size,
        )
    if reference.scheme == "document":
        if _document_attachment_ids(reference) is not None:
            raise PermissionError(
                "Document attachments are immutable; create a new attachment instead."
            )
        if reference.scheme == "document":
            from app.document.facade import describe_file_resource
        else:
            from app.memory import describe_file_resource
        from app.document import write_document_resource_text

        if not overwrite:
            raise FileExistsError(
                "document:// resources already exist; replacement must be explicit."
            )

        current = await describe_file_resource(
            UUID(reference.locator),
            agent_id=ctx.agent_id,
            expected_kind="document",
        )
        data = await write_document_resource_text(
            UUID(reference.locator),
            agent_id=ctx.agent_id,
            work_id=ctx.work_id,
            content=content,
            expected_revision=_as_optional_int(current.get("revision")),
        )
        return ResourceMutation(
            uri=str(reference),
            operation="write",
            state=str(data.get("state") or "written"),
            size=_as_optional_int(data.get("size")),
            revision=_as_optional_int(data.get("revision")),
        )
    if reference.scheme == "memory":
        raise PermissionError("memory:// resources are read-only through file tools.")
    if reference.scheme == "galaris":
        from .galaris_provider import galaris_resource_write

        if not reference.decoded_locator.startswith("skill/"):
            raise PermissionError(
                "galaris:// resources are read-only through file tools."
            )
        if not overwrite:
            raise FileExistsError(
                "galaris:// skill files already exist; replacement must be explicit."
            )
        return await galaris_resource_write(ctx, reference, content.encode("utf-8"))
    transport, service, _remote, _target = await _connected_transport(ctx, reference)
    if reference.scheme in {"http", "https"}:
        raise PermissionError(f"{reference.scheme}:// resources are read-only.")
    destination = normalize_destination_reference(
        service,
        reference.decoded_locator,
        fallback_filename=_resource_name(reference, "document.txt"),
    )
    if not overwrite:
        if isinstance(transport, ResourceMetadataTransport):
            try:
                await transport.resource_info(
                    reference.decoded_locator, include_sha256=False
                )
            except FileNotFoundError:
                pass
            else:
                raise FileExistsError(str(reference))
    fd, temporary_name = tempfile.mkstemp(prefix="galaris_resource_write_")
    os.close(fd)
    temporary = Path(temporary_name)
    try:
        temporary.write_text(content, encoding="utf-8")
        location = await upload_file(transport,
            temporary,
            destination.filename,
            target=destination.target,
            overwrite=overwrite,
        )
    finally:
        temporary.unlink(missing_ok=True)
    locator = _canonical_created_locator(
        reference.scheme,
        service,
        location,
        target=destination.target,
        filename=destination.filename,
    )
    return ResourceMutation(
        uri=_uri(reference.scheme, locator),
        operation="write",
        state="written",
        size=len(content.encode("utf-8")),
    )


@observe_operation
async def resource_create(
    ctx: ResourceContext,
    path: object,
    content: bytes = b"",
    *,
    name: str = "",
    document_format: str | None = None,
    max_bytes: int = _FILE_WRITE_LIMIT,
    operation_id: UUID | None = None,
) -> ResourceMutation:
    """Create a new resource and return the provider's complete canonical URI."""
    require_complete_content(content)
    return await _create_complete_resource(ctx, path, content, name=name,
        document_format=document_format, max_bytes=max_bytes, operation_id=operation_id)


async def recover_native_file_creation(ctx: ResourceContext, operation_id: UUID) -> ResourceMutation | None:
    if ctx.work_id is None:
        return None
    from app.document.facade import recover_document_file_creation

    receipt = await recover_document_file_creation(ctx.agent_id, ctx.work_id, operation_id)
    return ResourceMutation.model_validate(receipt) if receipt is not None else None


async def _create_complete_resource(
    ctx: ResourceContext, path: object, content: bytes = b"", *, name: str = "",
    document_format: str | None = None,
    max_bytes: int = _FILE_WRITE_LIMIT,
    operation_id: UUID | None = None,
) -> ResourceMutation:
    """Create from complete bytes; callers validate model-authored content separately."""
    limit = min(max(0, max_bytes), 100_000_000)
    if len(content) > limit:
        raise ValueError(f"File content exceeds {limit} bytes.")
    reference = await resolve_native_alias(ctx, parse_resource_uri(path, allow_empty=True))
    creation_options: _NativeCreationOptions = {}
    if operation_id is not None and not reference.locator:
        creation_options["operation_id"] = operation_id
    if reference.scheme != "document" or reference.locator:
        document_format = None
    if document_format in {"data", "dataset"} and (provider := native_provider("data")):
        return await provider.create(ctx, parse_resource_uri("data://", allow_empty=True), content,
                                     name=name, **creation_options)
    if provider := _resource_provider(reference):
        return await provider.create(ctx, reference, content, name=name,
                                     **(creation_options if reference.scheme == "data" else {}))
    clean_name = name.strip()
    if reference.scheme == "file":
        from io import BytesIO
        from fastapi import UploadFile
        from .managed_files import upload_managed_file

        if reference.locator:
            raise PermissionError("Managed file UUIDs are assigned by the server; create at file://")
        if not clean_name:
            raise ValueError("file_create at file:// requires a name")
        descriptor = await upload_managed_file(ctx, UploadFile(filename=clean_name, file=BytesIO(content), size=len(content)))
        return ResourceMutation(uri=descriptor.uri, operation="create", state="created", size=descriptor.size)
    if reference.scheme == "document":
        attachment_ids = _document_attachment_ids(reference)
        if attachment_ids is not None:
            document_id, attachment_id = attachment_ids
            if attachment_id is not None:
                raise ResourceUriError(
                    "Document attachment identifiers are assigned by the server; "
                    "create below document://<uuid>/attachments/."
                )
            if not clean_name:
                raise ResourceUriError(
                    "file_create requires name for a document attachment."
                )
            from app.document import create_document_attachment_file_resource

            data = await create_document_attachment_file_resource(
                document_id,
                agent_id=ctx.agent_id,
                name=clean_name,
                content=content,
            )
            return ResourceMutation(
                uri=_uri(
                    "document",
                    f"{document_id}/attachments/{data['id']}",
                ),
                operation="create",
                state="created",
                size=_as_optional_int(data.get("size_bytes")),
            )
        if reference.locator:
            raise ResourceUriError(
                "file_create accepts document:// without an identifier; the server assigns it."
            )
        from app.document import document_format_definition
        binary_format = document_format_definition(document_format or "text").storage_kind == "file"
        try:
            text = "" if binary_format else content.decode("utf-8")
        except UnicodeDecodeError as exc:
            raise ValueError("Text-based document formats require UTF-8 content") from exc
        from app.document import create_document_file_resource

        if creation_options:
            creation_options["runtime"] = ctx.runtime
        data = await create_document_file_resource(
            agent_id=ctx.agent_id,
            work_id=ctx.work_id,
            title=clean_name or "Document",
            content=text,
            document_format=document_format or "text",
            binary_content=content if binary_format else None,
            **creation_options,
        )
        return ResourceMutation(
            uri=_uri("document", str(data["id"])),
            operation="create",
            state="created",
            size=_as_optional_int(data.get("size")),
            revision=_as_optional_int(data.get("revision")),
        )
    if reference.scheme == "galaris":
        if reference.is_collection:
            if not clean_name:
                raise ResourceUriError(
                    "file_create requires name when path identifies a skill collection."
                )
            locator = "/".join(
                part for part in (reference.decoded_locator.rstrip("/"), clean_name) if part
            )
            reference = parse_resource_uri(_uri("galaris", locator))
        from .galaris_provider import galaris_resource_create

        return await galaris_resource_create(ctx, reference, content)
    if reference.scheme in {"memory", "http", "https"}:
        raise PermissionError(f"{reference.scheme}:// does not support file creation.")
    if reference.is_collection:
        if not clean_name:
            raise ResourceUriError(
                "file_create requires name when path identifies a collection."
            )
        locator = "/".join(
            part for part in (reference.decoded_locator.rstrip("/"), clean_name) if part
        )
        reference = parse_resource_uri(_uri(reference.scheme, locator))

    if reference.scheme == "console":
        transport, destination_filename = await _console_reference(ctx, reference)
        try:
            await transport.file_info(destination_filename, include_sha256=False)
        except FileNotFoundError:
            pass
        else:
            raise ResourceCreateConflict(str(reference))
        destination_transport = cast(FileTransport, transport)
        destination_target = ""
        service = ""
    else:
        destination_transport, service, _remote, _target = await _connected_transport(
            ctx, reference
        )
        destination = normalize_destination_reference(
            service,
            reference.decoded_locator,
            fallback_filename=_resource_name(reference, "resource.bin"),
        )
        if isinstance(destination_transport, ResourceMetadataTransport):
            try:
                await destination_transport.resource_info(
                    reference.decoded_locator,
                    include_sha256=False,
                )
            except FileNotFoundError:
                pass
            else:
                raise ResourceCreateConflict(str(reference))
        destination_filename = destination.filename
        destination_target = destination.target

    fd, temporary_name = tempfile.mkstemp(prefix="galaris_resource_create_")
    os.close(fd)
    temporary = Path(temporary_name)
    try:
        temporary.write_bytes(content)
        location = await upload_file(destination_transport,
            temporary,
            destination_filename,
            target=destination_target,
            overwrite=False,
        )
    finally:
        temporary.unlink(missing_ok=True)
    if reference.scheme == "console":
        created_uri = _console_uri(location)
    else:
        created_uri = _uri(
            reference.scheme,
            _canonical_created_locator(
                reference.scheme,
                service,
                location,
                target=destination_target,
                filename=destination_filename,
            ),
        )
    return ResourceMutation(
        uri=created_uri,
        operation="create",
        state="created",
        size=len(content),
    )


@observe_operation
async def resource_write(
    ctx: ResourceContext,
    uri: object,
    content: bytes,
    *,
    expected_revision: int | None = None,
    expected_etag: str | None = None,
    selector: str | None = None,
    atomic_console_replace: bool = False,
) -> ResourceMutation:
    """Replace one existing complete resource from bounded bytes."""
    require_complete_content(content)
    return await _write_complete_resource(ctx, uri, content,
        expected_revision=expected_revision, expected_etag=expected_etag, selector=selector,
        atomic_console_replace=atomic_console_replace)


async def _write_complete_resource(
    ctx: ResourceContext, uri: object, content: bytes, *,
    expected_revision: int | None = None, expected_etag: str | None = None,
    selector: str | None = None, edit_selection: bool = False,
    atomic_console_replace: bool = False,
) -> ResourceMutation:
    """Replace from complete bytes while retaining provider and revision checks."""
    if len(content) > _FILE_WRITE_LIMIT:
        raise ValueError(f"File content exceeds {_FILE_WRITE_LIMIT} bytes.")
    reference = await resolve_native_alias(ctx, parse_resource_uri(uri))
    if atomic_console_replace and reference.scheme != "console":
        raise ResourceValidationError("Atomic Console replacement requires a console:// file.")
    if reference.is_collection:
        raise ResourceUriError("file_write requires an exact destination file URI.")
    if selector is not None and (reference.scheme != "document" or len(reference.segments) != 1):
        raise ResourceValidationError("This resource does not support selected writes.")
    if provider := _resource_provider(reference):
        return await provider.write(ctx, reference, content, expected_revision=expected_revision, expected_etag=expected_etag)
    if reference.scheme == "document":
        if _document_attachment_ids(reference) is not None:
            raise PermissionError(
                "Document attachments are immutable; create a new attachment instead."
            )
        from app.document import write_document_resource_text

        data = await write_document_resource_text(
            UUID(reference.locator),
            agent_id=ctx.agent_id,
            work_id=ctx.work_id,
            content=content,
            expected_revision=expected_revision,
            selector=selector,
            edit_selection=edit_selection,
        )
        return ResourceMutation(
            uri=str(reference),
            operation="write",
            state=str(data.get("state") or "written"),
            size=_as_optional_int(data.get("size")),
            revision=_as_optional_int(data.get("revision")),
        )
    if reference.scheme == "memory":
        raise PermissionError(
            "memory:// resources are governed memories and cannot be replaced through "
            "generic file tools."
        )
    if reference.scheme == "galaris":
        from .galaris_provider import galaris_resource_write

        return await galaris_resource_write(
            ctx,
            reference,
            content,
            expected_revision=expected_revision,
            expected_etag=expected_etag,
        )
    if reference.scheme in {"http", "https"}:
        raise PermissionError(f"{reference.scheme}:// resources are read-only.")

    if reference.scheme == "console":
        transport, path = await _console_reference(ctx, reference)
        info = await transport.file_info(path, include_sha256=False)
        if info.is_dir:
            raise IsADirectoryError(str(reference))
        destination_transport = cast(FileTransport, transport)
        destination_filename = path
        destination_target = ""
        service = ""
    else:
        destination_transport, service, _remote, _target = await _connected_transport(
            ctx,
            reference,
        )
        destination = normalize_destination_reference(
            service,
            reference.decoded_locator,
            fallback_filename=_resource_name(reference, "resource.bin"),
        )
        if isinstance(destination_transport, MessengerFileTransport):
            raise NotImplementedError(
                f"{reference.scheme}:// attachments are immutable; use file_create to "
                "create a new attachment."
            )
        if not isinstance(destination_transport, ResourceMetadataTransport):
            raise NotImplementedError(
                f"{reference.scheme}:// cannot verify that a file exists before replacing it."
            )
        info = await destination_transport.resource_info(
            reference.decoded_locator,
            include_sha256=False,
        )
        if info.is_dir:
            raise IsADirectoryError(str(reference))
        destination_filename = destination.filename
        destination_target = destination.target
        if isinstance(destination_transport, VersionedFileTransport):
            if expected_etag is not None and expected_etag != info.etag:
                raise ResourceRevisionConflict("The file changed since it was read; read it again before writing.")
            expected_etag = expected_etag or info.etag
            if not expected_etag:
                raise ResourceValidationError("This file has no ETag; replacement cannot be protected.")

    fd, temporary_name = tempfile.mkstemp(prefix="galaris_resource_write_binary_")
    os.close(fd)
    temporary = Path(temporary_name)
    try:
        temporary.write_bytes(content)
        if atomic_console_replace:
            from app.console import ConsoleRunResource

            if not isinstance(ctx.console_resource, ConsoleRunResource):
                raise PermissionError("Atomic Console replacement requires the admitted Console binding.")
            location = await ctx.console_resource.files.upload_from(temporary, destination_filename, atomic_replace=True)
        else:
            location = await upload_file(destination_transport, temporary, destination_filename,
                                         target=destination_target, expected_etag=expected_etag)
    finally:
        temporary.unlink(missing_ok=True)

    if reference.scheme == "console":
        created_uri = _console_uri(location)
    else:
        locator = _canonical_created_locator(
            reference.scheme,
            service,
            location,
            target=destination_target,
            filename=destination_filename,
        )
        created_uri = _uri(reference.scheme, locator)
    return ResourceMutation(
        uri=created_uri,
        operation="write",
        state="written",
        size=len(content),
    )


@observe_operation
async def resource_append(
    ctx: ResourceContext,
    uri: object,
    content: str,
    *,
    expected_revision: int | None = None,
    expected_etag: str | None = None,
) -> ResourceMutation:
    require_complete_content(content)
    if len(content) > _TEXT_WRITE_LIMIT:
        raise ResourceValidationError(f"Text content exceeds {_TEXT_WRITE_LIMIT} characters.")
    reference = await resolve_native_alias(ctx, parse_resource_uri(uri))
    if provider := _resource_provider(reference):
        return await provider.append(ctx, reference, content, expected_revision=expected_revision, expected_etag=expected_etag)
    if reference.scheme == "console":
        transport, path = await _console_reference(ctx, reference)
        result = await transport.file_append_text(path, content)
        return ResourceMutation(
            uri=_console_uri(result.path),
            operation="append",
            state=result.state,
            size=result.size,
        )
    if reference.scheme == "document":
        if _document_attachment_ids(reference) is not None:
            raise PermissionError(
                "Document attachments are immutable; create a new attachment instead."
            )
        if expected_revision is None:
            raise ResourceValidationError("expected_revision is required for document appends; call file_read first.")
        from app.document import append_document_resource_text

        data = await append_document_resource_text(
            UUID(reference.locator),
            agent_id=ctx.agent_id,
            work_id=ctx.work_id,
            content=content,
            expected_revision=expected_revision,
        )
        return ResourceMutation(
            uri=str(reference),
            operation="append",
            state=str(data["state"]),
            size=_as_int(data["size_bytes"]),
            revision=_as_int(data["revision"]),
        )
    if reference.scheme == "galaris":
        from .galaris_provider import galaris_resource_append

        return await galaris_resource_append(ctx, reference, content)
    transport, _service, _remote, _target = await _connected_transport(ctx, reference)
    if isinstance(transport, VersionedFileTransport):
        text, etag = await _read_versioned_text(transport, reference, expected_etag)
        if len(text) + len(content) > _TEXT_WRITE_LIMIT:
            raise ResourceValidationError("The appended file exceeds the text editing limit.")
        result = await resource_write(ctx, reference, (text + content).encode("utf-8"), expected_etag=etag)
        return result.model_copy(update={"operation": "append", "state": "appended"})
    raise NotImplementedError(f"{reference.scheme}:// does not support text append.")


async def _read_versioned_text(transport: VersionedFileTransport, reference: ResourceUri, expected_etag: str | None) -> tuple[str, str]:
    with tempfile.TemporaryDirectory(prefix="galaris_resource_edit_") as folder:
        temporary = Path(folder) / "content"
        try:
            entry = await transport.download_versioned(reference.decoded_locator, temporary, max_bytes=_TEXT_WRITE_LIMIT * 4)
        except ValueError as exc:
            raise ResourceValidationError("The file exceeds the bounded text operation limit.") from exc
        if not entry.etag:
            raise ResourceValidationError("This file has no ETag; editing cannot be protected.")
        if expected_etag is not None and expected_etag != entry.etag:
            raise ResourceRevisionConflict("The file changed since it was read; read it again before editing.")
        try:
            text = await complete_io(temporary.read_text, encoding="utf-8", newline="")
        except UnicodeDecodeError as exc:
            raise ResourceValidationError("Editing and appending require a UTF-8 text file.") from exc
        if "\x00" in text or len(text) > _TEXT_WRITE_LIMIT:
            raise ResourceValidationError("The file is binary or exceeds the text editing limit.")
        return text, entry.etag


async def _read_complete_text(
    ctx: ResourceContext,
    reference: ResourceUri,
) -> str:
    """Read a complete bounded text resource for an explicit cross-provider copy."""

    text, _revision = await _read_complete_text_and_revision(ctx, reference)
    return text


async def _read_complete_text_and_revision(
    ctx: ResourceContext,
    reference: ResourceUri,
) -> tuple[str, int | None]:
    """Read complete bounded text and retain its first observed revision."""

    chunks: list[str] = []
    offset = 0
    revision: int | None = None
    while True:
        part = await resource_read(
            ctx,
            reference,
            offset=offset,
            max_chars=2_000_000 if reference.scheme in {"document", "memory"} else _TEXT_READ_LIMIT,
        )
        if part.encoding != "utf-8":
            raise ResourceValidationError("This operation supports UTF-8 text resources only.")
        if revision is None:
            revision = part.revision
        elif part.revision is not None and part.revision != revision:
            raise ResourceRevisionConflict("The resource changed while it was being read; read it again before retrying the edit.")
        chunks.append(part.content)
        if part.next_offset is None:
            return "".join(chunks), revision
        offset = part.next_offset
        if offset > _TEXT_WRITE_LIMIT:
            raise ValueError(
                "Text resource is too large for an implicit document-to-file copy."
            )


async def _read_complete_bytes(
    ctx: ResourceContext,
    reference: ResourceUri,
) -> bytes:
    """Read one bounded resource as bytes for a generic native-provider copy."""

    attachment_ids = _document_attachment_ids(reference)
    if attachment_ids is not None:
        document_id, attachment_id = attachment_ids
        if attachment_id is None:
            raise IsADirectoryError(str(reference))
        from app.document import read_document_attachment_file_resource

        _metadata, content = await read_document_attachment_file_resource(
            document_id,
            attachment_id,
            agent_id=ctx.agent_id,
        )
        if len(content) > _FILE_WRITE_LIMIT:
            raise ValueError(
                f"Resource exceeds the {_FILE_WRITE_LIMIT}-byte generic copy limit."
            )
        return content
    if is_agent_avatar_resource(reference):
        _descriptor, content = await galaris_avatar_file(ctx, reference)
        if len(content) > _FILE_WRITE_LIMIT:
            raise ValueError(f"Resource exceeds the {_FILE_WRITE_LIMIT}-byte generic copy limit.")
        return content
    if reference.scheme == "galaris" and reference.decoded_locator.startswith("skill/"):
        from .galaris_provider import galaris_skill_file_bytes

        content = await galaris_skill_file_bytes(ctx, reference)
        if len(content) > _FILE_WRITE_LIMIT:
            raise ValueError(
                f"Resource exceeds the {_FILE_WRITE_LIMIT}-byte generic copy limit."
            )
        return content
    chunks: list[bytes] = []
    offset = 0
    while True:
        part = await resource_read(
            ctx,
            reference,
            offset=offset,
            max_chars=_TEXT_READ_LIMIT,
        )
        if part.encoding == "base64":
            if offset:
                raise RuntimeError("Binary resource pagination is not supported.")
            chunks.append(base64.b64decode(part.content, validate=True))
        else:
            chunks.append(part.content.encode("utf-8"))
        total = sum(len(chunk) for chunk in chunks)
        if total > _FILE_WRITE_LIMIT:
            raise ValueError(
                f"Resource exceeds the {_FILE_WRITE_LIMIT}-byte generic copy limit."
            )
        if part.next_offset is None:
            return b"".join(chunks)
        offset = part.next_offset


async def _materialize_complete_bytes(
    ctx: ResourceContext,
    reference: ResourceUri,
) -> bytes:
    """Materialize one bounded copy source without the small-binary read limit."""

    fd, temporary_name = tempfile.mkstemp(prefix="galaris_resource_copy_")
    os.close(fd)
    temporary = Path(temporary_name)
    try:
        await materialize_resource(
            ctx,
            reference,
            temporary,
            max_bytes=_FILE_WRITE_LIMIT,
        )
        return temporary.read_bytes()
    finally:
        temporary.unlink(missing_ok=True)


@observe_operation
async def resource_edit(
    ctx: ResourceContext,
    uri: object,
    *,
    start_line: int | None = None,
    end_line: int | None = None,
    content: str,
    expected_revision: int | None = None,
    expected_etag: str | None = None,
    selector: str | None = None,
) -> ResourceMutation:
    """Replace a 1-based inclusive line range in one UTF-8 text resource."""
    require_complete_content(content)
    if len(content) > _TEXT_WRITE_LIMIT:
        raise ResourceValidationError(f"Text content exceeds {_TEXT_WRITE_LIMIT} characters.")
    if selector is not None:
        if start_line is not None or end_line is not None:
            raise ResourceValidationError("Provide a selector or a line range.")
        mutation = await _write_complete_resource(ctx, uri, content.encode("utf-8"),
            expected_revision=expected_revision, expected_etag=expected_etag, selector=selector, edit_selection=True)
        return mutation.model_copy(update={"operation": "edit", "state": "edited"})
    if start_line is None or end_line is None or start_line < 1 or end_line < start_line:
        raise ResourceValidationError("start_line and end_line must define a 1-based inclusive range.")
    reference = await resolve_native_alias(ctx, parse_resource_uri(uri))
    if provider := _resource_provider(reference):
        return await provider.edit(ctx, reference, start_line=start_line, end_line=end_line, content=content, expected_revision=expected_revision, expected_etag=expected_etag)
    if reference.scheme == "document" and expected_revision is None:
        raise ResourceValidationError("Document edits require expected_revision from file_read.")
    versioned = None
    if reference.scheme not in {"console", "document", "memory", "galaris", "http", "https"}:
        candidate, _service, _remote, _target = await _connected_transport(ctx, reference)
        if isinstance(candidate, VersionedFileTransport):
            versioned = candidate
    if versioned is not None:
        text, expected_etag = await _read_versioned_text(versioned, reference, expected_etag)
        observed_revision = None
    else:
        text, observed_revision = await _read_complete_text_and_revision(ctx, reference)
    if reference.scheme == "document" and observed_revision != expected_revision:
        raise ResourceRevisionConflict(
            f"Document revision conflict: expected {expected_revision}, "
            f"current revision is {observed_revision}; call file_read before retrying."
        )
    descriptor = await resource_info(ctx, reference) if reference.scheme == "document" else None
    if descriptor is not None and descriptor.media_type == "text/html":
        from core.util import html_blocks, normalize_html
        lines = html_blocks(text)
        content = normalize_html(content, profile="document")
    else:
        lines = text.splitlines(keepends=True)
    if end_line > len(lines):
        raise ResourceValidationError(
            f"Line range {start_line}-{end_line} exceeds the resource's {len(lines)} lines/blocks; "
            "use the complete blocks returned by file_read for HTML documents."
        )
    replacement = content
    replaced_block = "".join(lines[start_line - 1 : end_line])
    if replacement and replaced_block.endswith(("\n", "\r")) and not replacement.endswith(
        ("\n", "\r")
    ):
        replacement += "\r\n" if replaced_block.endswith("\r\n") else "\n"
    updated = "".join(lines[: start_line - 1]) + replacement + "".join(lines[end_line:])
    if versioned is not None and len(updated) > _TEXT_WRITE_LIMIT:
        raise ResourceValidationError("The edited file exceeds the text editing limit.")
    mutation = await resource_write(
        ctx,
        reference,
        updated.encode("utf-8"),
        expected_revision=(
            expected_revision if expected_revision is not None else observed_revision
        ),
        expected_etag=expected_etag,
    )
    return mutation.model_copy(
        update={"operation": "edit", "state": "edited"}
    )


@observe_operation
async def resource_copy(
    ctx: ResourceContext,
    source: object,
    destination: object,
    *,
    overwrite: bool = False,
) -> ResourceTransfer:
    source_ref = await resolve_native_alias(ctx, parse_resource_uri(source))
    destination_ref = await resolve_native_alias(ctx, parse_resource_uri(destination, allow_empty=True))
    from .skill_provider import check_copy
    await check_copy(ctx, source_ref, destination_ref)
    if _resource_provider(destination_ref):
        descriptor = await resource_info(ctx, source_ref)
        data = await _materialize_complete_bytes(ctx, source_ref)
        if destination_ref.is_collection:
            mutation = await _create_complete_resource(ctx, destination_ref, data, name=descriptor.name)
        else:
            if not overwrite:
                raise FileExistsError(str(destination_ref))
            current = await resource_info(ctx, destination_ref)
            mutation = await _write_complete_resource(ctx, destination_ref, data, expected_revision=current.revision)
        return ResourceTransfer(source_uri=str(source_ref), uri=mutation.uri, size=mutation.size or len(data))
    if destination_ref.scheme == "file":
        if destination_ref.locator:
            raise PermissionError("Managed files are immutable; copy into file://")
        from core.database import get_db
        from core.params import runtime_settings
        from core.storage import DiskFileDriver, ensure_disk_identity
        from .managed_files import persist_managed_file

        descriptor = await resource_info(ctx, source_ref)
        if descriptor.is_collection:
            raise IsADirectoryError(str(source_ref))
        await ensure_disk_identity(get_db())
        with tempfile.TemporaryDirectory(prefix=".copy-", dir=DiskFileDriver().root) as directory:
            staging = Path(directory) / "source"
            await materialize_resource(ctx, source_ref, staging, max_bytes=runtime_settings.MEMORY_RESOURCE_MAX_BYTES)
            created = await persist_managed_file(ctx, staging, name=descriptor.name, media_type=descriptor.media_type)
        return ResourceTransfer(source_uri=str(source_ref), uri=created.uri, size=created.size or 0)
    destination_ref = await _resolve_transfer_destination(
        ctx,
        source_ref,
        destination_ref,
    )
    destination_attachment_ids = _document_attachment_ids(destination_ref)
    if destination_attachment_ids is not None:
        _document_id, attachment_id = destination_attachment_ids
        if attachment_id is not None:
            raise PermissionError(
                "Document attachments are immutable; copy into the attachments collection."
            )
        data = await _materialize_complete_bytes(ctx, source_ref)
        source_name = (await resource_info(ctx, source_ref)).name
        mutation = await _create_complete_resource(
            ctx,
            destination_ref,
            data,
            name=source_name,
        )
        return ResourceTransfer(
            source_uri=str(source_ref),
            uri=mutation.uri,
            size=mutation.size or len(data),
        )
    if destination_ref.scheme == "galaris":
        data = await _read_complete_bytes(ctx, source_ref)
        target = destination_ref
        if target.is_collection:
            source_name = PurePosixPath(
                (await resource_info(ctx, source_ref)).name
            ).name
            target = parse_resource_uri(
                _uri("galaris", f"{target.decoded_locator.rstrip('/')}/{source_name}")
            )
        mutation = (
            await _write_complete_resource(ctx, target, data)
            if overwrite
            else await _create_complete_resource(ctx, target, data)
        )
        return ResourceTransfer(
            source_uri=str(source_ref),
            uri=mutation.uri,
            size=mutation.size or len(data),
        )
    if destination_ref.scheme == "document":
        from core.util import convert_to_html
        source_descriptor = await resource_info(ctx, source_ref)
        target_descriptor = None if destination_ref.is_collection else await resource_info(ctx, destination_ref)
        dataset = (target_descriptor or source_descriptor).media_type == "application/json"
        if dataset and destination_ref.is_collection and native_provider("data") is not None:
            mutation = await _create_complete_resource(ctx, "data://", await _materialize_complete_bytes(ctx, source_ref), name=source_descriptor.name)
            return ResourceTransfer(source_uri=str(source_ref), uri=mutation.uri, size=mutation.size or 0)
        try:
            text = await _read_complete_text(ctx, source_ref)
            if not dataset:
                text = convert_to_html(text, source_descriptor.media_type, profile="document")
        except ResourceValidationError as exc:
            raise ToolCallRejectedError(str(exc)) from exc
        except RichTextError as exc:
            # The destination has not been written. The same source URI may be corrected later.
            raise ToolCallRejectedError(
                f"{exc} Use a supported HTML fragment for the document body, "
                "or copy the original file to a document's attachments to preserve its bytes."
            ) from exc
        if destination_ref.is_collection:
            from app.document import create_document_file_resource

            title = (await resource_info(ctx, source_ref)).name
            data = await create_document_file_resource(
                agent_id=ctx.agent_id,
                work_id=ctx.work_id,
                title=title,
                content=text,
                document_format="data" if dataset else "text",
            )
            return ResourceTransfer(
                source_uri=str(source_ref),
                uri=_uri("document", str(data["id"])),
                size=_as_int(data["size"]),
            )
        mutation = await _write_complete_text(
            ctx,
            destination_ref,
            text,
            overwrite=overwrite,
        )
        return ResourceTransfer(
            source_uri=str(source_ref), uri=mutation.uri, size=mutation.size or 0
        )
    source_attachment_ids = _document_attachment_ids(source_ref)
    if source_attachment_ids is not None:
        _document_id, attachment_id = source_attachment_ids
        if attachment_id is None:
            raise IsADirectoryError(str(source_ref))
        data = await _read_complete_bytes(ctx, source_ref)
        target = destination_ref
        if target.is_collection:
            source_name = (await resource_info(ctx, source_ref)).name
            target = parse_resource_uri(
                _uri(target.scheme, f"{target.decoded_locator}{source_name}")
            )
        mutation = (
            await _write_complete_resource(ctx, target, data)
            if overwrite
            else await _create_complete_resource(ctx, target, data)
        )
        return ResourceTransfer(
            source_uri=str(source_ref),
            uri=mutation.uri,
            size=mutation.size or len(data),
        )
    if source_ref.scheme == "galaris" and source_ref.decoded_locator.startswith("skill/"):
        data = await _read_complete_bytes(ctx, source_ref)
        target = destination_ref
        if target.is_collection:
            source_name = PurePosixPath(
                (await resource_info(ctx, source_ref)).name
            ).name
            target = parse_resource_uri(
                _uri(target.scheme, f"{target.decoded_locator.rstrip('/')}/{source_name}")
            )
        mutation = (
            await _write_complete_resource(ctx, target, data)
            if overwrite
            else await _create_complete_resource(ctx, target, data)
        )
        return ResourceTransfer(
            source_uri=str(source_ref),
            uri=mutation.uri,
            size=mutation.size or len(data),
        )
    if source_ref.scheme in {"memory", "document", "galaris"}:
        data = await _read_complete_bytes(ctx, source_ref)
        name = (await resource_info(ctx, source_ref)).name
        target = destination_ref
        if target.is_collection:
            target = parse_resource_uri(
                _uri(target.scheme, f"{target.decoded_locator}{name}"), allow_empty=False
            )
        mutation = (
            await _write_complete_resource(ctx, target, data)
            if overwrite
            else await _create_complete_resource(ctx, target, data)
        )
        return ResourceTransfer(
            source_uri=str(source_ref), uri=mutation.uri, size=mutation.size or 0
        )
    if destination_ref.scheme == "memory":
        raise NotImplementedError(
            "memory:// resources are durable memories and require Memory domain tools."
        )
    if destination_ref.scheme in {"http", "https"}:
        raise PermissionError(f"{destination_ref.scheme}:// resources are read-only.")
    if source_ref.scheme == "console":
        source_transport, source_path = await _console_reference(ctx, source_ref)
        source_file_transport = cast(FileTransport, source_transport)
        source_remote, source_target = source_path, ""
        source_uri = _console_uri(source_path)
    else:
        source_file_transport, _source_service, source_remote, source_target = (
            await _connected_transport(ctx, source_ref)
        )
        source_uri = str(source_ref)
    source_name = reference_filename(source_remote, _resource_name(source_ref))
    if destination_ref.is_collection:
        source_name = await _transfer_source_name(ctx, source_ref, fallback=source_name)
    if destination_ref.scheme == "console":
        destination_transport, destination_path = await _console_reference(ctx, destination_ref)
        if destination_ref.is_collection:
            collection_path = "" if destination_path == "." else destination_path.rstrip("/")
            destination_path = "/".join(
                part for part in (collection_path, source_name) if part
            )
        if not overwrite:
            try:
                await destination_transport.file_info(
                    destination_path, include_sha256=False
                )
            except FileNotFoundError:
                pass
            else:
                raise FileExistsError(str(destination_ref))
        location, size = await transfer(
            source_file_transport,
            source_remote,
            cast(FileTransport, destination_transport),
            source_target=source_target,
            filename=destination_path,
        )
        return ResourceTransfer(
            source_uri=source_uri,
            uri=_console_uri(location),
            size=size,
        )
    destination_transport, destination_service = (
        await _connected_destination_transport(
            ctx,
            destination_ref,
            fallback_locator=f"placeholder/{source_name}",
        )
    )
    destination_spec = normalize_destination_reference(
        destination_service,
        destination_ref.decoded_locator,
        fallback_filename=source_name,
    )
    if destination_ref.is_collection and destination_ref.decoded_locator:
        destination_spec = normalize_destination_reference(
            destination_service,
            f"{destination_ref.decoded_locator.rstrip('/')}/{source_name}",
            fallback_filename=source_name,
        )
    if not overwrite:
        if isinstance(destination_transport, ResourceMetadataTransport):
            candidate = "/".join(
                part
                for part in (destination_spec.target, destination_spec.filename)
                if part
            )
            try:
                await destination_transport.resource_info(
                    candidate, include_sha256=False
                )
            except FileNotFoundError:
                pass
            else:
                raise FileExistsError(str(destination_ref))
    location, size = await transfer(
        source_file_transport,
        source_remote,
        destination_transport,
        source_target=source_target,
        dest_target=destination_spec.target,
        filename=destination_spec.filename,
        overwrite=overwrite,
    )
    locator = _canonical_created_locator(
        destination_ref.scheme,
        destination_service,
        location,
        target=destination_spec.target,
        filename=destination_spec.filename,
    )
    return ResourceTransfer(
        source_uri=source_uri,
        uri=_uri(destination_ref.scheme, locator),
        size=size,
    )


@observe_operation
async def resource_delete(ctx: ResourceContext, uri: object, *, expected_etag: str | None = None, recursive: bool = False) -> ResourceMutation:
    reference = await resolve_native_alias(ctx, parse_resource_uri(uri))
    if reference.scheme == "file":
        from .managed_files import delete_managed_file

        await delete_managed_file(ctx, UUID(reference.locator))
        return ResourceMutation(uri=str(reference), operation="delete", state="deleted")
    if provider := _resource_provider(reference):
        return await provider.delete(ctx, reference, expected_etag=expected_etag)
    if reference.scheme == "console":
        transport, path = await _console_reference(ctx, reference)
        if recursive:
            if not isinstance(transport, ResourceCollectionDeletionTransport):
                raise NotImplementedError("This console cannot delete a directory.")
            result = await transport.resource_delete_collection(path)
        else:
            result = await transport.file_delete(path)
        return ResourceMutation(
            uri=_console_uri(result.path),
            operation="delete",
            state=result.state,
            size=result.size,
        )
    if reference.scheme == "galaris":
        if reference.decoded_locator.startswith("skill/"):
            from .galaris_provider import galaris_resource_delete

            return await galaris_resource_delete(ctx, reference)
        raise PermissionError(
            "galaris:// resources are read-only business snapshots. Deleting this URI would "
            "not delete its work item, Process, Goal, cycle, or conversation; use the owning "
            "domain tool when that operation exists."
        )
    attachment_ids = _document_attachment_ids(reference)
    if attachment_ids is not None:
        document_id, attachment_id = attachment_ids
        if attachment_id is None:
            raise PermissionError("A document attachment collection cannot be deleted.")
        from app.document import delete_document_attachment_file_resource

        await delete_document_attachment_file_resource(
            document_id,
            attachment_id,
            agent_id=ctx.agent_id,
        )
        return ResourceMutation(
            uri=str(reference),
            operation="delete",
            state="deleted",
        )
    if reference.scheme in {"memory", "document"}:
        raise PermissionError(
            f"{reference.scheme}:// resources cannot be deleted through generic file tools; "
            "use the owning Memory or document operation."
        )
    if reference.scheme in {"http", "https"}:
        raise PermissionError(f"{reference.scheme}:// resources are read-only.")
    transport, _service, _remote, _target = await _connected_transport(ctx, reference)
    if isinstance(transport, MessengerFileTransport):
        raise PermissionError(
            f"{reference.scheme}:// Messenger resources cannot be deleted through "
            "generic file tools."
        )
    if not isinstance(transport, ResourceDeletionTransport):
        raise NotImplementedError(f"{reference.scheme}:// does not support deletion.")
    if recursive:
        if not isinstance(transport, ResourceCollectionDeletionTransport):
            raise NotImplementedError("This provider cannot delete a directory.")
        result = await transport.resource_delete_collection(reference.decoded_locator)
    elif expected_etag is not None:
        if not isinstance(transport, ResourceConditionalDeletionTransport):
            raise NotImplementedError("This provider cannot conditionally delete a file.")
        result = await transport.resource_delete_conditional(reference.decoded_locator, expected_etag=expected_etag)
    else:
        result = await transport.resource_delete(reference.decoded_locator)
    return ResourceMutation(
        uri=str(reference), operation="delete", state=result.state, size=result.size
    )


@observe_operation
async def resource_rename(
    ctx: ResourceContext,
    uri: object,
    name: str,
    *,
    expected_lock_version: int | None = None,
) -> ResourceMutation:
    """Change a title or basename without replacing content or crossing parents."""
    reference = await resolve_native_alias(ctx, parse_resource_uri(uri))
    if reference.scheme in {"document", "data"}:
        if len(reference.segments) != 1 or reference.is_collection:
            raise PermissionError("Rename requires a Document or Dataset resource URI, not a collection or attachment")
        name = name.strip()
        if not name or len(name) > 500 or any(ord(char) < 32 for char in name):
            raise ResourceRenameRejected("A title must contain 1 to 500 characters without control characters")
        if expected_lock_version is None or isinstance(expected_lock_version, bool) or expected_lock_version < 1:
            raise ResourceRenameRejected("Read file_info first and pass its lock_version as expected_lock_version")
        if provider := _resource_provider(reference):
            if not isinstance(provider, NativeResourceRenamer):
                raise PermissionError("This provider does not support renaming")
            return await provider.rename(ctx, reference, name, expected_lock_version=expected_lock_version)
        if reference.scheme == "data":
            raise PermissionError("The Dataset provider is unavailable")
        descriptor = await resource_info(ctx, reference)
        if descriptor.metadata.get("document_format") not in {"text", "html"}:
            raise PermissionError("Use the owning domain to rename this resource; only editorial Document titles can be renamed here")
        from app.document import DocumentUpdate, update_item

        item = await update_item(UUID(reference.locator),
            DocumentUpdate(title=name, expected_lock_version=expected_lock_version),
            actor_agent_id=ctx.agent_id, actor_work_id=ctx.work_id, include_revisions=False)
        return ResourceMutation(uri=str(reference), source_uri=str(reference), operation="rename",
            state="renamed", name=item.title, size=item.size_bytes,
            revision=item.revision, lock_version=item.lock_version)
    if expected_lock_version is not None:
        raise ResourceRenameRejected("expected_lock_version applies only to Document and Dataset titles")
    from core.storage import validate_file_name
    from .resource_uri import NATIVE_RESOURCE_SCHEMES

    name = validate_file_name(name)
    if reference.scheme in NATIVE_RESOURCE_SCHEMES and reference.scheme != "console":
        raise PermissionError("Use the owning domain to rename this resource")
    descriptor = await resource_info(ctx, reference)
    reference = parse_resource_uri(descriptor.uri)
    if "move" not in descriptor.capabilities or not reference.locator.strip("/."):
        raise PermissionError("This resource cannot be renamed")
    parent = reference.locator.rstrip("/").rpartition("/")[0]
    destination = f"{reference.scheme}://{parent + '/' if parent else ''}{quote(name, safe='')}"
    result = await resource_move(ctx, reference, destination, overwrite=False, exact_destination=True)
    renamed_uri = result.uri.rstrip("/") + "/" if descriptor.is_collection else result.uri
    return ResourceMutation(uri=renamed_uri, source_uri=result.source_uri, operation="rename",
        state="renamed", name=name, size=result.size)


@observe_operation
async def resource_move(
    ctx: ResourceContext,
    source: object,
    destination: object,
    *,
    overwrite: bool = False,
    exact_destination: bool = False,
) -> ResourceTransfer:
    source_ref = await resolve_native_alias(ctx, parse_resource_uri(source))
    destination_ref = await resolve_native_alias(ctx, parse_resource_uri(destination, allow_empty=True))
    if source_ref.scheme == "galaris" or destination_ref.scheme == "galaris":
        if (
            source_ref.scheme == "galaris"
            and destination_ref.scheme == "galaris"
            and source_ref.decoded_locator.startswith("skill/")
            and destination_ref.decoded_locator.startswith("skill/")
        ):
            from .galaris_provider import galaris_resource_move

            destination_ref = await _resolve_transfer_destination(
                ctx,
                source_ref,
                destination_ref,
            )
            mutation = await galaris_resource_move(
                ctx,
                source_ref,
                destination_ref,
                overwrite=overwrite,
            )
            return ResourceTransfer(
                source_uri=str(source_ref),
                uri=mutation.uri,
                size=mutation.size or 0,
                moved=True,
            )
        raise PermissionError(
            "galaris:// resources cannot be moved; copy a readable resource to another scheme."
        )
    if source_ref.scheme in {"memory", "document", "data", "http", "https"}:
        raise PermissionError(
            f"{source_ref.scheme}:// resources cannot be moved because generic file tools "
            "cannot delete the source; use file_copy instead."
        )
    if not exact_destination:
        destination_ref = await _resolve_transfer_destination(ctx, source_ref, destination_ref)
    if source_ref.scheme == destination_ref.scheme == "console":
        transport, source_path = await _console_reference(ctx, source_ref)
        _same, destination_path = await _console_reference(ctx, destination_ref)
        if destination_ref.is_collection:
            collection_path = (
                "" if destination_path == "." else destination_path.rstrip("/")
            )
            destination_path = "/".join(
                part
                for part in (collection_path, PurePosixPath(source_path).name)
                if part
            )
        if not overwrite:
            try:
                await transport.file_info(destination_path, include_sha256=False)
            except FileNotFoundError:
                pass
            else:
                raise FileExistsError(str(destination_ref))
        result = await transport.file_move(source_path, destination_path, overwrite=overwrite)
        return ResourceTransfer(
            source_uri=_console_uri(source_path),
            uri=_console_uri(result.path),
            size=result.size,
            moved=True,
        )
    if source_ref.scheme == destination_ref.scheme and source_ref.scheme not in {
        "memory",
        "document",
    }:
        transport, _service, _remote, _target = await _connected_transport(ctx, source_ref)
        if isinstance(transport, ResourceRelocationTransport):
            destination_locator = destination_ref.decoded_locator
            if destination_ref.is_collection:
                destination_locator = "/".join(
                    part
                    for part in (
                        destination_locator.rstrip("/"),
                        _resource_name(source_ref),
                    )
                    if part
                )
            result = await transport.resource_move(
                source_ref.decoded_locator,
                destination_locator,
                overwrite=overwrite,
            )
            return ResourceTransfer(
                source_uri=str(source_ref),
                uri=_uri(destination_ref.scheme, result.path),
                size=result.size,
                moved=True,
            )
    source_etag: str | None = None
    if source_ref.scheme != "console":
        source_transport, _service, _remote, _target = await _connected_transport(
            ctx, source_ref
        )
        if isinstance(source_transport, MessengerFileTransport) or not isinstance(
            source_transport, ResourceDeletionTransport
        ):
            raise PermissionError(
                f"{source_ref.scheme}:// resources cannot be moved because the source "
                "provider does not support deletion; use file_copy instead."
            )
        if isinstance(source_transport, VersionedFileTransport):
            if not isinstance(source_transport, ResourceConditionalDeletionTransport):
                raise NotImplementedError("Use file_copy: this provider cannot conditionally delete the copied version.")
            source_etag = (await resource_info(ctx, source_ref)).etag
            if not source_etag:
                raise ResourceValidationError("Use file_copy: the source has no ETag to protect its deletion.")
    copied = await resource_copy(ctx, source_ref, destination_ref, overwrite=overwrite)
    try:
        await resource_delete(ctx, source_ref, expected_etag=source_etag)
    except Exception as exc:
        raise RuntimeError(
            f"Resource copied to {copied.uri}, but source deletion failed; "
            "the operation is a copy, not a completed move."
        ) from exc
    copied.moved = True
    return copied


def _name_matches(descriptor: ResourceDescriptor, query: str) -> bool:
    folded = query.casefold()
    return folded in descriptor.name.casefold() or folded in descriptor.uri.casefold()


async def _search_paginated(
    ctx: ResourceContext, reference: ResourceUri, query: str, *,
    mode: Literal["name", "text", "semantic"], recursive: bool,
    limit: int, cursor: str | None, transport: ResourcePaginatedListingTransport,
    service: str,
) -> ResourceSearchResult:
    """Advance the provider traversal, including pages that contain no matches."""
    scope = hashlib.sha256(json.dumps([ctx.agent_id, str(reference), query, mode, recursive]).encode()).hexdigest()
    provider_cursor: str | None = None
    if cursor:
        if len(cursor) > 100_000:
            raise ResourceValidationError("Invalid file search cursor")
        try:
            decoded: object = json.loads(base64.urlsafe_b64decode(cursor.encode()))
            if not isinstance(decoded, dict):
                raise ValueError("Invalid cursor object")
            value = cast(dict[str, object], decoded)
            token = value.get("cursor")
            if value.get("scope") != scope or not isinstance(token, str):
                raise ValueError("Cursor scope mismatch")
            provider_cursor = token
        except (ValueError, TypeError) as exc:
            raise ResourceValidationError("Search cursor belongs to a different query or context") from exc
    hits: list[ResourceSearchHit] = []
    scanned = 0
    skipped = 0
    budget = 50 if mode == "text" else _SEARCH_SCAN_LIMIT
    async with asyncio.timeout(300):
        while scanned < budget and len(hits) < limit:
            listing = await transport.resource_list_page(
                reference.decoded_locator, recursive=recursive,
                limit=min(limit - len(hits), budget - scanned), cursor=provider_cursor,
            )
            for entry in listing.entries:
                scanned += 1
                descriptor = _entry_descriptor(reference.scheme, entry, capabilities=_transport_capabilities(service, entry))
                excerpt = ""
                matched = _name_matches(descriptor, query)
                if mode == "text":
                    matched = False
                    if not entry.is_dir:
                        if not isinstance(transport, VersionedFileTransport):
                            raise NotImplementedError("Paginated text search requires a versioned reader")
                        try:
                            text, _etag = await _read_versioned_text(transport, parse_resource_uri(descriptor.uri), None)
                        except (ResourceValidationError, FileNotFoundError, PermissionError):
                            skipped += 1
                            continue
                        position = text.casefold().find(query.casefold())
                        matched = position >= 0
                        if matched:
                            excerpt = text[max(0, position - 120):position + len(query) + 240]
                if matched:
                    hits.append(ResourceSearchHit(resource=descriptor, excerpt=excerpt))
            previous = provider_cursor
            provider_cursor = listing.next_cursor
            if not provider_cursor:
                break
            if provider_cursor == previous:
                raise RuntimeError("File provider returned a cursor that does not advance")
            # A page may spend its DAV request budget closing empty folders.
            if not listing.entries:
                break
    next_cursor = base64.urlsafe_b64encode(json.dumps({"scope": scope, "cursor": provider_cursor}).encode()).decode() if provider_cursor else None
    return ResourceSearchResult(
        uri=str(reference), query=query, mode=mode, hits=hits,
        truncated=bool(next_cursor), next_cursor=next_cursor,
        degraded=bool(skipped),
        degradation_reason=f"{skipped} unreadable, non-text or oversized files were skipped on this page." if skipped else None,
    )


@observe_operation
async def resource_search(
    ctx: ResourceContext,
    uri: object,
    query: str,
    *,
    mode: Literal["name", "text", "semantic"] = "name",
    recursive: bool = True,
    max_results: int | None = None,
    cursor: str | None = None,
) -> ResourceSearchResult:
    reference = await resolve_native_alias(ctx, parse_resource_uri(uri, allow_empty=True))
    from app.memory import personal_record_for_turn
    from .document_folders import is_document_folder, folder_list
    subject_kind = personal_record_for_turn(query, agent_id=ctx.agent_id, turn=ctx.conversation_turn)
    if is_document_folder(reference):
        if mode != "name":
            raise NotImplementedError("Document folder collections support name search")
        listing = await folder_list(ctx, reference, limit=max(1, min(max_results or 50, 500)),
            cursor=cursor, query=query)
        return ResourceSearchResult(uri=listing.uri, query=query, mode=mode,
            hits=[ResourceSearchHit(resource=entry) for entry in listing.entries],
            truncated=listing.truncated, next_cursor=listing.next_cursor)
    if ((mode != "name" or subject_kind is not None) and reference.locator and not reference.is_collection and not cursor
            and reference.scheme not in {"data", "memory", "https", "http"} and query.strip()):
        from app.memory import resolve_recall_scope
        from .resource_index_query import search_resource_index

        personal = subject_kind is not None
        _, contact = (await resolve_recall_scope(agent_id=ctx.agent_id, work_id=ctx.work_id,
            conversation_turn=ctx.conversation_turn)) if personal else (None, None)
        indexed = await search_resource_index(ctx, query, mode="semantic" if mode == "semantic" else "text",
            uri=str(reference), limit=1,
            contact_item_id=contact, strict_contact_scope=personal, subject_kind=subject_kind)
        if indexed is not None:
            return indexed
        if personal:
            return ResourceSearchResult(uri=str(reference), query=query, mode=mode,
                                        relevance_status="no_sufficient_evidence", evidence_status="no_evidence")
    if provider := _resource_provider(reference):
        return await provider.search(ctx, reference, query, mode=mode, recursive=recursive, max_results=max_results, cursor=cursor)
    normalized_query = query.strip()
    if not normalized_query:
        raise ValueError("A non-empty file search query is required.")
    # A public HTTPS path ending in a slash may identify a page, not a collection.
    if mode != "name" and reference.scheme == "https":
        from .document_search import search_https_document
        return await search_https_document(ctx, reference, normalized_query, mode=mode, cursor=cursor)
    if (mode != 'name' and reference.locator
        and not reference.is_collection
        and (reference.scheme not in {'galaris', 'memory', 'document', 'data'}
             or _document_attachment_ids(reference) is not None)):
        descriptor = await resource_info(ctx, reference)
        if not descriptor.is_collection:
            from .document_search import search_document
            return await search_document(ctx, descriptor, normalized_query, mode=mode, cursor=cursor)
    limit = 50 if max_results is None else max(1, min(max_results, 500))
    if reference.scheme == "file":
        if reference.locator:
            raise NotADirectoryError(str(reference))
        if mode != "name":
            raise NotImplementedError("Managed files expose name search")
        from .managed_files import list_managed_files
        listing = await list_managed_files(ctx, limit=limit, cursor=cursor, name_query=normalized_query)
        return ResourceSearchResult(uri=listing.uri, query=normalized_query, mode=mode,
            hits=[ResourceSearchHit(resource=entry) for entry in listing.entries],
            truncated=listing.truncated, next_cursor=listing.next_cursor)
    if reference.scheme == "galaris":
        from .galaris_provider import galaris_resource_search

        return await galaris_resource_search(
            ctx,
            reference,
            normalized_query,
            mode=mode,
            max_results=limit,
            cursor=cursor,
        )
    if (
        reference.scheme in {"memory", "document"}
        and _document_attachment_ids(reference) is None
    ):
        from app.memory import parse_source_time_query

        if reference.scheme == "document":
            from app.document.facade import search_file_resources
        else:
            from app.memory import search_file_resources

        combined = (reference.scheme == "memory" and not reference.locator
                    and (mode != "name" or parse_source_time_query(normalized_query) is not None
                         or subject_kind is not None)
                    and (not cursor or cursor.startswith("index:")))
        offset = max(0, int((cursor or "0").removeprefix("index:")))
        recall_scope: tuple[UUID | None, UUID | None] | None = None
        if combined:
            from app.memory import federated_candidate_limit, resolve_recall_scope, search_file_resources as search_memories

            recall_scope = await resolve_recall_scope(agent_id=ctx.agent_id, work_id=ctx.work_id,
                                                       conversation_turn=ctx.conversation_turn)
            data = await search_memories(agent_id=ctx.agent_id, work_id=ctx.work_id, conversation_turn=ctx.conversation_turn,
                expected_kind="memory", query=normalized_query, mode=mode,
                limit=federated_candidate_limit(offset, limit), offset=0, record_access=False, recall_scope=recall_scope,
                require_personal_subject=subject_kind is not None)
        else:
            data = await search_file_resources(agent_id=ctx.agent_id, work_id=ctx.work_id, conversation_turn=ctx.conversation_turn,
                expected_kind=cast(Literal["memory", "document"], reference.scheme), query=normalized_query, mode=mode,
                limit=max_results if reference.scheme == "memory" else limit, offset=offset)
        hits = [
            ResourceSearchHit(
                resource=ResourceDescriptor(
                    uri=str(item["uri"]),
                    name=str(item["title"] if reference.scheme == "document" else item["filename"] or item["title"]),
                    media_type=str(item["media_type"]),
                    size=_as_int(item["size"]),
                    modified_at=cast(str | None, item["updated_at"]),
                    revision=_as_int(item["revision"]),
                    checksum=str(item["checksum"]),
                    capabilities=(
                        list(_DOCUMENT_CAPABILITIES)
                        if item["node_kind"] == "document" and bool(item["can_write"])
                        else list(_MEMORY_CAPABILITIES)
                    ),
                    metadata=cast(dict[str, Any], item["metadata"]),
                ),
                score=_as_float(item["score"]),
                excerpt=str(item["excerpt"]),
                chronology=cast("SourceChronology | None", item.get("chronology")),
                retrieval_sources=cast(list[str], item.get("retrieval_sources", [])),
                source_refs=cast(list[str], item.get("source_refs", [])),
                conflicts=cast(list[dict[str, Any]], item.get("conflicts", [])),
                passages=cast(list[dict[str, Any]], item.get("passages", [])),
            )
            for item in cast(list[dict[str, object]], data["hits"])
        ]
        result = ResourceSearchResult(
            uri=str(reference),
            query=normalized_query,
            mode=mode,
            hits=hits,
            retrieval_mode=cast(Literal["lexical", "hybrid"] | None, data.get("retrieval_mode")),
            degraded=bool(data.get("degraded", False)),
            degradation_reason=cast(str | None, data.get("degradation_reason")),
            ranking_version=cast(str | None, data.get("ranking_version")),
            relevance_status=cast(Literal["matched", "no_sufficient_evidence"] | None, data.get("relevance_status")),
            evidence_status=cast(Literal["unassessed", "no_evidence"] | None, data.get("evidence_status")),
            candidate_window_exhausted=bool(data.get("candidate_window_exhausted", False)),
            index_coverage=cast(dict[str, Any] | None, data.get("index_coverage")),
            truncated=bool(data["has_more"]),
            next_cursor=(
                str(data["next_offset"]) if data["next_offset"] is not None else None
            ),
        )
        if recall_scope is not None:
            from app.memory import record_llm_retrieval
            from .resource_index_query import merge_memory_resource_hits

            fused = await merge_memory_resource_hits(ctx, result, offset=offset, limit=limit,
                contact_item_id=recall_scope[1], subject_kind=subject_kind)
            by_uri = {str(item["uri"]): UUID(str(item["id"])) for item in cast(list[dict[str, object]], data["hits"])}
            await record_llm_retrieval(agent_id=ctx.agent_id, work_id=ctx.work_id, query=normalized_query,
                item_scores=[(identity, hit.score or 0.0) for hit in fused.hits
                    if "resource-index" not in hit.retrieval_sources and (identity := by_uri.get(hit.resource.uri)) is not None])
            return fused
        return result
    if mode == "semantic":
        raise NotImplementedError(
            f"{reference.scheme}:// does not expose semantic file search."
        )
    if reference.scheme not in {"console", "document", "memory", "galaris", "http", "https"}:
        probe = ResourceUri(reference.scheme, f"{reference.locator.rstrip('/')}/placeholder".lstrip("/"))
        transport, _service, _remote, _target = await _connected_transport(ctx, probe)
        if isinstance(transport, ResourcePaginatedListingTransport):
            return await _search_paginated(
                ctx, reference, normalized_query, mode=mode, recursive=recursive,
                limit=limit, cursor=cursor, transport=transport, service=_service,
            )
    offset = max(0, int(cursor or "0"))
    listing = await resource_list(
        ctx,
        reference,
        recursive=recursive,
        max_entries=_SEARCH_SCAN_LIMIT,
    )
    hits: list[ResourceSearchHit] = []
    for descriptor in listing.entries:
        excerpt = ""
        matched = _name_matches(descriptor, normalized_query)
        if mode == "text" and not descriptor.is_collection:
            try:
                text = await resource_read(
                    ctx, descriptor.uri, max_chars=_TEXT_READ_LIMIT
                )
            except (UnicodeDecodeError, ValueError, RuntimeError, NotImplementedError):
                continue
            if text.encoding != "utf-8":
                continue
            folded = text.content.casefold()
            position = folded.find(normalized_query.casefold())
            matched = position >= 0
            if matched:
                start = max(0, position - 120)
                excerpt = text.content[start : position + len(normalized_query) + 240]
        if matched:
            hits.append(ResourceSearchHit(resource=descriptor, excerpt=excerpt))
    selected = hits[offset : offset + limit]
    has_more = offset + limit < len(hits) or listing.truncated
    return ResourceSearchResult(
        uri=listing.uri,
        query=normalized_query,
        mode=mode,
        hits=selected,
        truncated=has_more,
        next_cursor=str(offset + limit) if has_more else None,
    )


__all__ = [
    "_json_model",
    "list_schemes",
    "resource_append",
    "resource_copy",
    "resource_create",
    "resource_delete",
    "resource_info",
    "resource_accessible",
    "resource_list",
    "resource_move",
    "resource_read",
    "resource_edit",
    "resource_search",
    "resource_write",
]
