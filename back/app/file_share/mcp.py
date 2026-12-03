"""File sharing and transfer MCP tools exposed to Galaris agents."""

from __future__ import annotations
from app.agent import EffectDescriptorV1

import base64
import binascii
from pathlib import Path, PurePosixPath
from tempfile import TemporaryDirectory
from typing import Annotated, Any, Literal

from pydantic import Field

from app.services import RecoverableToolError
from app.services.contracts import ToolArgumentsRejectedError, ToolCallRejectedError, ToolPermissionRejectedError, current_tool_execution
from app.services.mcp_loader import McpToolContext, context_language, mcp_tool
from core.document import MAX_PDF_EXPORT_BYTES, convert_to_pdf
from core.util import RichTextError, complete_io

from .resource_contracts import ResourceContext
from .resource_uri import ResourceRevisionConflict, ResourceUriError, ResourceValidationError, parse_resource_uri
from .resource_service import (
    IncompleteResourceContent,
    ResourceCreateConflict,
    _json_model,
    require_complete_content,
    list_schemes,
    preferred_local_resource_uri,
    resource_append,
    resource_copy,
    resource_create,
    resource_delete,
    resource_edit,
    resource_info,
    resource_list,
    resource_move,
    resource_read,
    resource_rename,
    resource_write,
    materialize_resource,
)

ResourceSelector = Annotated[str, Field(min_length=1, max_length=1024)]


async def _context_language(ctx: McpToolContext) -> str:
    return await context_language(ctx)


async def _resource_context(ctx: McpToolContext) -> ResourceContext:
    from app.skill import can_manage_skill_resources

    return ResourceContext(
        agent_id=ctx.agent_id,
        runtime=ctx.runtime,
        task_id=ctx.task_id,
        console_resource=ctx.resource("console"),
        language=await _context_language(ctx),
        skill_management=await can_manage_skill_resources(ctx.agent_id),
        conversation_turn=ctx.resource("conversation_turn"),
    )


async def _file_preflight(ctx: McpToolContext, arguments: dict[str, Any]) -> dict[str, Any]:
    """Freeze existing targets and bounded collection membership before approval."""
    import hashlib
    from pathlib import Path
    from tempfile import TemporaryDirectory
    content = arguments.get("content")
    if isinstance(content, str):
        decoded = _decode_content(content, "base64" if arguments.get("encoding") == "base64" else "utf-8")
        try:
            require_complete_content(decoded)
        except IncompleteResourceContent as exc:
            raise ToolArgumentsRejectedError(str(exc)) from exc
    context = await _resource_context(ctx)
    snapshots: dict[str, Any] = {}
    for key in ("uri", "source", "destination"):
        uri = arguments.get(key)
        if not isinstance(uri, str) or not uri:
            continue
        if key == "destination" and uri.strip() in {"document://", "data://", "file://"}:
            snapshots[key] = {"uri": uri, "new_resource": True}
            continue
        try:
            descriptor = await resource_info(context, uri)
        except FileNotFoundError:
            if key == "destination":
                snapshots[key] = {"uri": uri, "exists": False}
                continue
            raise
        snapshot = descriptor.model_dump(include={"uri", "name", "is_collection", "size", "modified_at", "revision", "lock_version", "etag", "capabilities"})
        if descriptor.is_collection:
            listing = await resource_list(context, uri, recursive=True, max_entries=200)
            if listing.truncated:
                raise RecoverableToolError("The authorization cannot freeze more than 200 collection targets. Select a smaller scope.")
            snapshot["entries"] = sorted((entry.model_dump(include={"uri", "is_collection", "size", "modified_at", "revision", "etag"})
                for entry in listing.entries), key=lambda entry: str(entry["uri"]))
        elif descriptor.revision is None and descriptor.etag is None:
            if descriptor.size is not None and descriptor.size > 50 * 1024 * 1024:
                raise RecoverableToolError("This provider exposes no file revision; the authorization snapshot is limited to 50 MiB.")
            with TemporaryDirectory(prefix="galaris-authorization-file-") as temporary:
                path = Path(temporary) / "snapshot"
                await materialize_resource(context, uri, path, max_bytes=50 * 1024 * 1024)
                with path.open("rb") as stream:
                    snapshot["sha256"] = hashlib.file_digest(stream, "sha256").hexdigest()
        snapshots[key] = snapshot
    return snapshots


class FileEditRejected(RecoverableToolError, ToolCallRejectedError):
    """The edit was refused before any replacement took effect."""


class FileAppendRejected(RecoverableToolError, ToolCallRejectedError):
    """A revision precondition refused the append before any write."""


def _decode_content(
    content: str,
    encoding: Literal["utf-8", "base64"],
) -> bytes:
    if encoding == "utf-8":
        return content.encode("utf-8")
    try:
        return base64.b64decode(content, validate=True)
    except (binascii.Error, ValueError) as exc:
        raise ValueError("content must be valid base64 when encoding='base64'.") from exc


@mcp_tool("file_sharing", approval="enabled", approval_reason="Governed bounded read or control without a new sensitive effect",

    name="file_schemes",
    description=(
        "List the resource URI schemes accessible to this agent, with examples and exact "
        "file capabilities. Use it before choosing a store. console:// is advertised only "
        "when a console is active; otherwise no local filesystem exists."
    ),
    effect_policy="read",
    concurrency_policy="safe",
)
async def file_schemes(ctx: McpToolContext) -> str:
    """Return native and connected virtual-file providers."""

    from app.document import document_format_catalogue
    return _json_model({"schemes": await list_schemes(await _resource_context(ctx)),
        "document_formats": document_format_catalogue()})


@mcp_tool("file_sharing", approval="enabled", approval_reason="Governed bounded read or control without a new sensitive effect",

    name="file_list",
    description=(
        "List a resource collection by URI, for example console://reports/, "
        "document://<uuid>/attachments/, nextcloud://Shared/, telegram://<room-id>/, or "
        "galaris://task/, galaris://calendar/, galaris://topic/, galaris://processes/ or galaris://processes/runs/. "
        "Calendar objects expose stable references and safe metadata; "
        "use calendar tools for events. With Gestion des compétences access, galaris://skill/ lists managed "
        "skill packages and galaris://skill/<code>/ lists their files. "
        "When uri is omitted, console:// is listed if the run owns a console; otherwise "
        "an explicit provider URI is required. "
        "Connected provider schemes are always exact Tool codes."
    ),
    effect_policy="read",
    concurrency_policy="safe",
)
async def list_files(
    ctx: McpToolContext,
    uri: str = "",
    recursive: bool = False,
    max_entries: int = 100,
    cursor: str = "",
) -> str:
    """List files through the URI facade."""

    resource_ctx = await _resource_context(ctx)
    selected_uri = uri or preferred_local_resource_uri(resource_ctx, "")
    result = await resource_list(
        resource_ctx,
        selected_uri,
        recursive=recursive,
        max_entries=max_entries,
        cursor=cursor or None,
    )
    return _json_model(result)


@mcp_tool("file_sharing", approval="enabled", approval_reason="Governed bounded read or control without a new sensitive effect",

    name="file_info",
    description="Show normalized metadata and capabilities for one resource URI.",
    effect_policy="read",
    concurrency_policy="safe",
)
async def file_info(
    ctx: McpToolContext,
    uri: str,
    include_checksum: bool = False,
) -> str:
    """Show provider-independent resource metadata."""

    actor = await _resource_context(ctx)
    resource = await resource_info(actor, uri, include_checksum=include_checksum)
    if not resource.is_collection:
        from .resource_index_query import index_details

        details = await index_details(actor, resource.uri)
        if details:
            resource.metadata = {**resource.metadata, "resource_index": details}
    return _json_model(resource)


@mcp_tool("file_sharing", approval="enabled", approval_reason="Governed bounded read or control without a new sensitive effect",

    name="file_search",
    description=(
        "Search a collection, or query an exact document file URI. Returns canonical "
        "resource URIs that can be passed directly to every compatible file tool. "
        "mode='semantic' on an exact PDF, Office or text file URI (including file://UUID and "
        "document attachments) for bounded RAG passages with physical pages and character offsets. "
        "Exact public HTTPS URLs default to mode='text', including URLs ending in '/'. "
        "Use search_web to discover sources across sites. Collections default to mode='name'. "
        "Use mode='text' for lexical passages without embedding calls. Repeat with another query "
        "to investigate further; one exact-file result contains selected passages, has no pagination, "
        "and does not create a memory. Access is rechecked for each query. "
        "For exact-file RAG, index_coverage describes retrieval; indexing_status refers to the separate file catalogue. "
        "Use galaris:// to find calendars, tasks, conversation rounds, goals, goal cycles, and assigned "
        "processes; authorized skill files are searched below galaris://skill/. "
        "galaris:// supports name and text search on collections such as galaris://task/. "
        "Use file_read for an exact galaris:// resource and memory:// for "
        "semantic recall. On document://, mode='name' matches titles and filenames only and "
        "returns compact metadata without body excerpts; use mode='text' or 'semantic' to "
        "search document content. memory:// retains hybrid recall in every mode. "
        "During Process input collection, identical searches can replay for 30 seconds within the same human message. "
        "Use refresh=true after a known source change; change the query or ask the human instead of repeating empty searches. "
        "On data://, text searches JSON keys and values; semantic uses the configured vector "
        "index with explicit lexical fallback. Dataset passages include JSON pointers and "
        "revisions. Use dataset_query for exact filters, projections and numeric aggregates."
    ),
    effect_policy="read",
    concurrency_policy="safe",
)
async def search_files(
    ctx: McpToolContext,
    uri: str,
    query: str,
    mode: Literal["name", "text", "semantic"] | None = None,
    recursive: bool = True,
    max_results: int | None = None,
    cursor: str = "",
    refresh: bool = False,
) -> str:
    """Search one virtual resource tree."""

    if uri.strip().lower().startswith("https://"):
        if mode == "name":
            raise ToolArgumentsRejectedError(
                "This HTTPS URI names one file. Use mode='text' for exact passages or "
                "mode='semantic' for content retrieval. Use search_web to discover web sources."
            )
        mode = mode or "text"
    mode = mode or "name"
    if mode == "semantic" and uri.strip().lower().startswith("galaris://"):
        raise RecoverableToolError(
            "galaris:// supports only name and text search. Retry with mode='text', "
            "or use memory:// for semantic recall."
        )

    from .operation_memos import search_with_replay
    result = await search_with_replay(
        await _resource_context(ctx),
        uri,
        query,
        mode=mode,
        recursive=recursive,
        max_results=max_results,
        cursor=cursor or None,
        refresh=refresh,
    )
    return _json_model(result)


@mcp_tool("file_sharing", approval="enabled", approval_reason="Governed bounded read or control without a new sensitive effect",

    name="file_read",
    effect_descriptor=EffectDescriptorV1(capability="file.read", kind="read", target_arguments=("uri",), idempotence="read_only", receipt="resource"),
    description=(
        "Read any resource URI. UTF-8 text is returned in bounded pages; small binary files "
        "are returned completely as base64. Keep large binaries out of model context: pass their "
        "exact URI to file_search with mode='semantic' for cited document passages, or "
        "use a specialized tool, or copy to console:// only when console software must handle "
        "them. Raw base64 is not decoded text or verified page coverage: do not claim full PDF/Office "
        "reading from a binary payload. Use document_analyze for exhaustive or visual analysis of "
        "documents. Use next_offset to continue text reads. Dataset JSON pages retain character offsets and include "
        "one-based start_line/end_line, total_lines and start_line_complete/end_line_complete flags for file_edit; "
        "a false flag means the first/last line is partial, so read its missing text before replacing that line. "
        "A document://folders/<uuid>/ read returns a complete JSON hierarchy page of up to 200 items, "
        "including subfolders and nested Documents, filtered by live access rights. Its fixed item budget "
        "replaces max_chars: offset and next_offset count items (offset_unit=item). Follow all pages; "
        "continuations attach to parent_key from earlier pages, and keys distinguish repeated placements. "
        "HTML Memory/document pages contain complete numbered blocks, format, profile and revision. "
        "Their offsets count blocks. Start with the default max_chars=20000. If a block requires "
        "more, retry with the same offset and revision and the reported max_chars (up to 2 MB)."
        " For a document:// URI, pass revision to read that exact saved revision. "
        "Optional selector reads a format-defined subpart, with offsets within that selection. "
        "For galaris://processes/runs/<uuid>, /nodes/<page> and /events/<cursor> page through native "
        "run occurrences and events using next_node_page and next_event_cursor. "
        "For a mind map, selector='/nodes' lists branches, a branch ID selects its JSON, "
        "and '<branch-id>/body_html' reads its rich content."
    ),
    effect_policy="read",
    concurrency_policy="safe",
)
async def read_file(
    ctx: McpToolContext,
    uri: str,
    offset: int = 0,
    max_chars: int = 20_000,
    revision: Annotated[int, Field(ge=1)] | None = None,
    selector: ResourceSelector | None = None,
) -> str:
    """Read automatically detected text or binary content."""

    return _json_model(
        await resource_read(
            await _resource_context(ctx), uri, offset=offset, max_chars=max_chars, revision=revision, selector=selector
        )
    )


@mcp_tool("file_sharing", approval="enabled", approval_reason="Creates a PDF in the selected authorized resource destination",
    name="file_to_pdf", conversation_policy="deferred", timeout_seconds=300,
    authorization_preflight=_file_preflight,
    description=(
        "Convert a readable resource to a real PDF without an AI model or console. "
        "source is its exact canonical URI; destination is a writable collection such as file:// "
        "or an unused exact .pdf URI. Supports PNG/JPEG/WebP/GIF/TIFF/BMP images (all frames, up to 100), "
        "Word/Excel/PowerPoint and OpenDocument files, RTF, HTML, SVG, Markdown, UTF-8/UTF-16 text, "
        "CSV/TSV, JSON/XML/YAML, and existing PDFs. Preserves the original and never overwrites an existing destination. "
        "HTML rendering is static: no scripts or external resources. Spreadsheet exports follow printable layout. "
        "Unsupported binary formats, archives, audio and video are rejected explicitly. "
        "Returns the created application/pdf URI, source URI, page count and conversion warnings. "
        "An unchanged source and identical destination may reuse a verified earlier conversion. "
        "Use that URI for a Process requiring PDF instead of asking the human to convert it. "
        "Limits: 64 MB source/output, 8 MB text/HTML input and 2000 PDF pages; renderer limits also apply."
    ),
)
async def file_to_pdf(ctx: McpToolContext, source: str, destination: str) -> str:
    """Publish a complete validated PDF through the same authorized resource facade."""
    try:
        if not destination.strip():
            raise ValueError("Provide a writable PDF destination, such as file://")
        reference = parse_resource_uri(destination, allow_empty=True)
        if not reference.is_collection and PurePosixPath(reference.decoded_locator).suffix.lower() != ".pdf":
            raise ValueError("The destination must be a collection or an unused .pdf URI")
        context = await _resource_context(ctx)
        with TemporaryDirectory(prefix="galaris_pdf_export_") as temporary:
            root = Path(temporary)
            original, output_dir = root / "original", root / "output"
            materialized = await materialize_resource(context, source, original, max_bytes=MAX_PDF_EXPORT_BYTES)
            from .operation_memos import conversion_key, converted_resource, remember_conversion
            key = await conversion_key(context, original, uri=materialized.uri, name=materialized.name,
                media_type=materialized.media_type, destination=str(reference), operation="pdf-export/v1")
            cached = await converted_resource(context, key)
            if cached is not None:
                return _json_model(cached)
            result = await convert_to_pdf(original, materialized.name, materialized.media_type, output_dir)
            data = await complete_io((output_dir / "export.pdf").read_bytes)
            mutation = await resource_create(context, reference, data,
                name=(PurePosixPath(materialized.name).stem or "export") + ".pdf" if reference.is_collection else "",
                max_bytes=MAX_PDF_EXPORT_BYTES)
        receipt = {"uri": mutation.uri, "source_uri": materialized.uri, "media_type": "application/pdf",
            "size": len(data), **result.model_dump()}
        await remember_conversion(context, key, receipt, data)
        return _json_model(receipt)
    except (ValueError, PermissionError, FileExistsError, FileNotFoundError) as error:
        raise RecoverableToolError(str(error)) from error


def _ignored_file_create_arguments(_ctx: McpToolContext, arguments: dict[str, Any]) -> tuple[str, ...]:
    try:
        reference = parse_resource_uri(arguments.get("path"), allow_empty=True)
    except ResourceUriError:
        return ()
    if not reference.is_collection:
        return ("name", "document_format")
    if reference.scheme != "document" or reference.locator:
        return ("document_format",)
    return ()


def _file_create_payload(path: str, content: str, encoding: Literal["utf-8", "base64"],
                         document_format: str | None) -> bytes:
    try:
        reference = parse_resource_uri(path, allow_empty=True)
        payload = _decode_content(content, encoding)
        require_complete_content(payload)
    except ValueError as exc:
        raise ToolArgumentsRejectedError(str(exc)) from exc
    if not payload.strip() and not reference.locator and (
            reference.scheme == "data" or (reference.scheme == "document" and document_format in {"data", "dataset"})):
        raise ToolArgumentsRejectedError(
            "Dataset creation requires the content argument containing valid JSON, "
            "for example content='[]' or content='{}'. Create at path='data://' "
            "and return its exact data:// URI. No Dataset was created."
        )
    return payload


def _validate_file_create_arguments(_ctx: McpToolContext, arguments: dict[str, Any]) -> None:
    _file_create_payload(arguments["path"], arguments["content"], arguments["encoding"], arguments["document_format"])


@mcp_tool("file_sharing", approval="ask", approval_reason="Mutation, disclosure, paid processing or execution requires one-action approval",

    name="file_create",
    ignored_arguments=_ignored_file_create_arguments,
    validate_arguments=_validate_file_create_arguments,
    effect_descriptor=EffectDescriptorV1(capability="file.create", kind="create", target_arguments=("path",),
        reversible=True, receipt="resource", ordinary_creation_schemes=("file", "document", "data", "console"),
        ordinary_creation_prefixes=("galaris://skill/personnal/{agent_id}/",),
        creation_parent_patterns=(r"(?P<parent>galaris://processes/runs/[0-9a-fA-F-]{36})/attachments/",)),
    description=(
        "Create a new complete text or binary file and return its canonical URI. "
        "Use path='file://' plus name for an independent private managed file; its returned file://UUID "
        "is stable and does not expose a host path. "
        "An exact file path supplies the filename. For a collection path, pass name. Use path='document://' to let Galaris assign "
        "a new document URI. Use path='data://' for an independent Dataset with valid UTF-8 JSON; "
        "its canonical URI is data://UUID and its content remains free JSON. "
        "Dataset creation requires the content argument containing complete valid JSON, "
        "for example '[]' or '{}'; omitting content is rejected before creation. "
        "Document formats include text (HTML), data (JSON), and mindmap (structured JSON); document_format remains immutable. "
        "For document_format='mindmap', use a version 1 source with a nodes array; for example "
        "'{\"version\":1,\"nodes\":[{\"id\":\"root\",\"parent\":null,\"title\":\"Project\"}]}'. "
        "Use selectors with file_read, file_write and file_edit for structured branch operations. "
        "The data format at document:// returns data://. file_schemes lists the available formats. "
        "For an HTML document, content must be an editorial HTML fragment "
        "with encoding='utf-8', for example '<h1>Report</h1><p>Findings.</p>', not Markdown "
        "or a full HTML page with html/head/body tags. Put each application's form, style and script elements "
        "in its own top-level section and leave editorial text outside. Use standalone SVG figures for static charts. "
        "An HTML form declares a Dataset with data-dataset='data://UUID' (verified legacy document:// aliases also work), optionally data-dataset-alias='entries'. "
        "Inside the sandbox use galaris.datasets.read/append/replace, with the read revision for mutations; "
        "share both the page and Dataset explicitly. Source editing preserves this ordinary HTML. "
        "Use document://<uuid>/attachments/ plus name to attach a file to "
        "an editable document. Choose a destination scheme returned by file_schemes; console:// "
        "is the local filesystem whenever it is advertised. With personal Skills management, create "
        "your own skill at galaris://skill/personnal/<YOUR_AGENT_ID>/<code>/SKILL.md with valid UTF-8 "
        "Markdown starting with YAML frontmatter name: <code> and description. File Sharing delegates "
        "to Skills validation and live permissions; a new personal package is enabled for its owner only. "
        "This private creation needs no pre-existing exact URI grant. Generic creation below "
        "galaris://skill/<code>/ requires global Skills management and a sourced Task target. "
        "For galaris://processes/runs/<uuid>/attachments/ plus name, a sourced grant for that exact "
        "run or its attachments collection is required, along with live Process write access. "
        "Goal, Task and Process definition snapshots remain read-only: use goal_create, task_run "
        "or process_create for those business operations. "
        "Existing resources are never overwritten."
    ),
)
async def create_file(
    ctx: McpToolContext,
    path: str,
    content: str = "",
    encoding: Literal["utf-8", "base64"] = "utf-8",
    name: str = "",
    document_format: str | None = None,
) -> str:
    """Create a complete resource without overwriting an existing one."""

    from app.document.contracts import DatasetCreationContentError

    payload = _file_create_payload(path, content, encoding, document_format)
    execution = current_tool_execution()
    operation_id = execution.operation_id if execution is not None and ctx.task_id is not None else None
    try:
        created = await resource_create(
            await _resource_context(ctx),
            path,
            payload,
            name=name,
            document_format=document_format,
            operation_id=operation_id,
        )
    except DatasetCreationContentError as exc:
        raise ToolArgumentsRejectedError(f"{exc}. Correct the content argument and retry. No Dataset was created.") from exc
    except ResourceCreateConflict as exc:
        raise ToolCallRejectedError("The target already exists. Choose a different path or use file_write for an intentional update.") from exc
    return _json_model(created)


@mcp_tool("file_sharing", approval="ask", approval_reason="Mutation, disclosure, paid processing or execution requires one-action approval",

    name="file_write",
    effect_descriptor=EffectDescriptorV1(capability="file.write", kind="mutate", target_arguments=("uri",), reversible=True, receipt="resource"),
    authorization_preflight=_file_preflight,
    description=(
        "Replace an existing file or a format-defined subpart identified by optional selector. "
        "For a mind map, a branch ID replaces its JSON with the same ID and parent, or "
        "'<branch-id>/body_html' replaces only the branch HTML. Pass text with encoding='utf-8' or binary bytes "
        "as base64. document://, data:// and galaris://skill/ files accept expected_revision from "
        "file_read (mandatory for Documents and Datasets); Dataset replacements must remain valid JSON. "
        "For prose documents, read all content needed for a complete replacement first; "
        "prefer file_edit for a focused update. Galaris document-content changes retain prior revisions. "
        "Document formats cannot change. Use file_create for new resources. Skill definitions are validated and "
        "system skills remain read-only."
        " For Nextcloud, pass expected_etag from file_read to reject stale replacements."
        " For galaris://contact/<uuid>, expected_etag from file_read/file_info is mandatory. "
        "Write JSON containing display_name and/or coordinates (phone_numbers, postal_addresses). "
        "Omitted fields are preserved; supplied coordinate lists replace the current lists. "
        "You may also edit the full JSON snapshot, preserving all identity and metadata fields unchanged."
    ),
)
async def write_file(
    ctx: McpToolContext,
    uri: str,
    content: str,
    encoding: Literal["utf-8", "base64"] = "utf-8",
    expected_revision: int | None = None,
    expected_etag: str | None = None,
    selector: ResourceSelector | None = None,
) -> str:
    """Write a complete text or binary file through a provider adapter."""

    return _json_model(
        await resource_write(
            await _resource_context(ctx),
            uri,
            _decode_content(content, encoding),
            expected_revision=expected_revision,
            expected_etag=expected_etag,
            selector=selector,
        )
    )


@mcp_tool("file_sharing", approval="ask", approval_reason="Mutation, disclosure, paid processing or execution requires one-action approval",

    name="file_append",
    effect_descriptor=EffectDescriptorV1(capability="file.write", kind="mutate", target_arguments=("uri",), reversible=True, receipt="resource"),
    authorization_preflight=_file_preflight,
    description=(
        "Append UTF-8 text to a resource URI when its provider supports append. HTML documents require complete valid blocks and expected_revision. "
        "For prose documents, append distinct new content or intended chronological entries; "
        "use file_edit to integrate corrections or overlapping information into existing passages. "
        "Dataset appends must leave the complete data:// resource valid JSON; normally use file_write or file_edit instead. Use it to "
        "extend local files, document:// resources, and authorized galaris://skill/ files "
        "without resending existing content. Nextcloud supports conditional append; pass expected_etag from file_read when known."
    ),
)
async def append_file(ctx: McpToolContext, uri: str, content: str, expected_revision: int | None = None, expected_etag: str | None = None) -> str:
    """Append text through a provider adapter."""

    from app.document import DocumentConflictError

    try:
        return _json_model(
            await resource_append(await _resource_context(ctx), uri, content, expected_revision=expected_revision, expected_etag=expected_etag)
        )
    except (DocumentConflictError, ResourceRevisionConflict) as exc:
        raise FileAppendRejected(f"{exc} Use file_read before retrying the append.") from exc


@mcp_tool("file_sharing", approval="ask", approval_reason="Mutation, disclosure, paid processing or execution requires one-action approval",

    name="file_edit",
    effect_descriptor=EffectDescriptorV1(capability="file.write", kind="mutate", target_arguments=("uri",), reversible=True, receipt="resource"),
    authorization_preflight=_file_preflight,
    description=(
        "Replace a 1-based inclusive range in an existing UTF-8 resource, or pass selector "
        "for a format-defined edit with no line range. For a mind map, selector='/nodes' "
        "accepts content containing a JSON array of 1 to 50 add, edit, move or remove operations. "
        "Each operation supplies node_id, and add requires parent_id and title. Use the exact URI "
        "returned by file_read. Task edits require write authorization for that target. "
        "For HTML documents, "
        "start_line/end_line identify complete blocks returned by file_read, content is valid HTML, "
        "and expected_revision is mandatory. Use this for focused prose corrections or consolidation. "
        "Match the first and last replacement blocks to that numbered range. A heading outside "
        "the range is retained: do not repeat it in content. Check the replacement with its "
        "retained neighbours before editing. "
        "Preserve useful detail and sources; Galaris document-content changes retain prior revisions. "
        "data:// Datasets use actual lines and require "
        "expected_revision; the complete result must remain valid JSON. For "
        "example start_line=10 and end_line=14 rewrites lines 10 through 14. Binary resources "
        "are rejected. Pass expected_revision for galaris://skill/ when known. For Nextcloud, "
        "pass expected_etag from file_read when known. On a revision or ETag conflict, read again "
        "and locate the range in the current content before resubmitting the edit. If the "
        "history contains an omission marker, read the actual range and send the complete "
        "replacement content."
        " Contact JSON at galaris://contact/<uuid> requires expected_etag from file_read/file_info; "
        "only display_name and coordinates are editable, and the result must remain valid JSON."
    ),
)
async def edit_file(
    ctx: McpToolContext,
    uri: str,
    start_line: int | None = None,
    end_line: int | None = None,
    content: str | None = None,
    expected_revision: int | None = None,
    expected_etag: str | None = None,
    selector: ResourceSelector | None = None,
) -> str:
    """Edit a line range or a format-defined selection."""

    from app.document import DocumentConflictError, DocumentPermissionError

    if content is None:
        raise ToolArgumentsRejectedError("content is required for file_edit.")
    try:
        edited = await resource_edit(
            await _resource_context(ctx),
            uri,
            start_line=start_line,
            end_line=end_line,
            content=content,
            expected_revision=expected_revision,
            expected_etag=expected_etag,
            selector=selector,
        )
    except IncompleteResourceContent as exc:
        raise ToolArgumentsRejectedError(str(exc)) from exc
    except DocumentPermissionError as exc:
        raise ToolPermissionRejectedError("Document edit access denied. No edit was made.") from exc
    except (ResourceValidationError, ResourceUriError, RichTextError) as exc:
        raise FileEditRejected(str(exc)) from exc
    except (ResourceRevisionConflict, DocumentConflictError) as exc:
        raise FileEditRejected(
            f"{exc} Use file_read to locate the range in the current content before retrying."
        ) from exc
    except ValueError as exc:
        if selector is None:
            raise
        raise FileEditRejected(str(exc)) from exc
    return _json_model(edited)


def _validate_copy_references(_ctx: McpToolContext, arguments: dict[str, Any]) -> None:
    try:
        parse_resource_uri(arguments["source"])
        parse_resource_uri(arguments["destination"], allow_empty=True)
    except ResourceUriError as exc:
        raise ToolArgumentsRejectedError(str(exc)) from exc


@mcp_tool("file_sharing", approval="ask", approval_reason="Mutation, disclosure, paid processing or execution requires one-action approval",

    name="file_copy",
    validate_arguments=_validate_copy_references,
    authorization_preflight=_file_preflight,
    description=(
        "Copy bytes between any two resource URIs with bounded memory. An existing collection "
        "or provider space keeps the source name even when its trailing / is omitted; use / "
        "to identify a collection that does not exist yet. Use console://... to copy "
        "files into or out of the local console filesystem. Copy JSON to data:// to create "
        "an independent Dataset and keep the returned data:// URI. The legacy JSON copy into "
        "document:// also returns data://. For HTML at document://, use the empty "
        "collection to create a Document, an existing UUID with overwrite=true, or "
        "document://<uuid>/attachments/ to add the source as an attachment."
    ),
)
async def copy_file(
    ctx: McpToolContext,
    source: str,
    destination: str,
    overwrite: bool = False,
) -> str:
    """Copy a file across virtual providers."""

    return _json_model(
        await resource_copy(
            await _resource_context(ctx),
            source,
            destination,
            overwrite=overwrite,
        )
    )


@mcp_tool("file_sharing", approval="ask", approval_reason="Renaming changes an existing resource",
    name="file_rename",
    effect_descriptor=EffectDescriptorV1(capability="file.write", kind="mutate", target_arguments=("uri",), reversible=True, receipt="resource"),
    authorization_preflight=_file_preflight,
    description=(
        "Rename one existing resource. On document://<uuid> and data://<uuid>, change only its "
        "title: the canonical URI, content, content revision, attachments and sharing stay unchanged. "
        "Read file_info first and pass its lock_version as expected_lock_version for either type. "
        "Goal-controlled titles remain protected. On mutable path-based files, change the basename "
        "within the same parent without overwriting another entry; use the returned URI afterward. "
        "Use file_edit for body changes and file_move for relocation."
    ),
)
async def rename_file(ctx: McpToolContext, uri: str, name: str,
                      expected_lock_version: int | None = None) -> str:
    """Rename through the provider and retain the canonical resource identity."""
    return _json_model(await resource_rename(await _resource_context(ctx), uri, name,
        expected_lock_version=expected_lock_version))


@mcp_tool("file_sharing", approval="ask", approval_reason="Mutation, disclosure, paid processing or execution requires one-action approval",

    name="file_move",
    authorization_preflight=_file_preflight,
    description=(
        "Move or rename a local file, mutable connected-provider file, or an "
        "auxiliary file within the same authorized galaris://skill/<code>/ directory. A "
        "collection or provider-space destination keeps the source name, including when an "
        "existing collection is given without its trailing /. Cross-provider moves require "
        "deletion "
        "support; memory://, document://, Galaris business snapshots, SKILL.md, and Web sources "
        "must use file_copy instead. To change a Document or Dataset title, use file_rename."
    ),
)
async def move_file(
    ctx: McpToolContext,
    source: str,
    destination: str,
    overwrite: bool = False,
) -> str:
    """Move a resource without silently losing a copied source."""

    return _json_model(
        await resource_move(
            await _resource_context(ctx),
            source,
            destination,
            overwrite=overwrite,
        )
    )


@mcp_tool("file_sharing", approval="ask", approval_reason="Mutation, disclosure, paid processing or execution requires one-action approval",

    name="file_delete",
    effect_descriptor=EffectDescriptorV1(capability="file.delete", kind="delete", target_arguments=("uri",), receipt="resource"),
    authorization_preflight=_file_preflight,
    description=(
        "Delete one resource URI when its provider supports generic deletion. Memory, documents "
        "themselves, Messenger attachments, Galaris business snapshots, and SKILL.md require "
        "their domain tool. A document attachment can be deleted when the agent may edit its "
        "parent document. Authorized auxiliary galaris://skill/ files can also be deleted."
    ),
)
async def delete_file(ctx: McpToolContext, uri: str) -> str:
    """Delete through an authorized provider adapter."""

    return _json_model(await resource_delete(await _resource_context(ctx), uri))
