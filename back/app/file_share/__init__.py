"""Streaming file transfer across canonical providers and external services.

Every service implements the same ``FileTransport`` protocol. Streaming-capable pairs transfer
directly with bounded memory; legacy transports retain a temporary-file fallback. External
services are registered bridges and Messenger attachments keep their provider identity.
"""

from app.services import register_connection_probe
from .connection_diagnostics import test_saved_connection as _test_saved_connection

register_connection_probe("file_share", _test_saved_connection)

from typing import TYPE_CHECKING
from sqlalchemy import true
if TYPE_CHECKING:
    from app.agent import AgentManagementScope

from . import file_share_service
from .browser_policy import resource_privileges as resource_privileges
from .browser_policy import review_resource as review_resource
from .browser_policy import review_calendar_event_label as review_calendar_event_label
from .native_providers import register_native_provider, register_resource_aliases
from .models import FileCatalogEntry, FileIndexRun, FileObservationRepair
from .indexing import indexing_tick, repair_tick, start_index_run, cancel_index_run, prune_index_history, refresh_known_tick
from .catalogue import annotate_catalogue_entry, catalogue_access_clause, catalogue_source_readable, catalogue_sources_readable
from .catalogue import reconcile_catalogue_root_titles as reconcile_catalogue_root_titles
from .resource_observation import observe_received_resources as observe_received_resources
from app.memory import register_source_access, register_url_reference_merger
from .catalogue import merge_catalogue_url_references

register_url_reference_merger("file_catalogue", merge_catalogue_url_references)

register_source_access("file_catalogue", catalogue_access_clause, catalogue_source_readable,
                       batch_reader=catalogue_sources_readable)
from .bridges import (
    FileShareBridge,
    FileShareBridgeInfo,
    FileShareParamInfo,
    available_bridges,
    builtin_file_indexing_modes as builtin_file_indexing_modes,
    prepare_plugin_file_share_bridges,
    register,
)
from .messenger_transport import MessengerFileTransport
from .path_normalization import (
    FilePathError,
    join_file_references,
    normalize_transport_reference,
    normalize_file_reference,
)
from .transport import (
    FileTransport,
    ShareableFileTransport,
    StreamingFileTransport,
    transfer,
)
from .resource_contracts import (
    DeliveredResource,
    MaterializedResource,
    ResourceCapability,
    ResourceContext,
    ResourceDescriptor,
    ResourceListing,
    ResourceMutation,
    ResourceSchemeDescription,
    ResourceSearchHit,
    ResourceSearchResult,
    ResourceRead,
    ResourceTransfer,
)
from .resource_delivery import deliver_resource_to_messenger
from .resource_description import record_resource_description
from .resource_service import (
    require_document_source_scope as require_document_source_scope,
    list_schemes,
    materialize_resource,
    preferred_local_resource_uri,
    resource_accessible,
    accessible_resource_info,
    resource_append,
    resource_copy,
    resource_create,
    recover_native_file_creation,
    resource_delete,
    resource_info,
    resource_list,
    resource_move,
    resource_read,
    resource_rename,
    resource_edit,
    resource_search,
    resource_write,
)
from .resource_analysis import MEDIA_ANALYSIS_SOURCE, ResourceAnalysis, media_analysis_readable, resource_analysis

register_source_access(MEDIA_ANALYSIS_SOURCE, lambda _identity: true(), media_analysis_readable)

from .resource_uri import (
    NATIVE_RESOURCE_SCHEMES,
    PROTOCOL_SCHEMES,
    FUTURE_RESOURCE_SCHEMES,
    RESERVED_TOOL_CODES,
    SYSTEM_SERVICE_CODES,
    ResourceUri,
    ResourceUriError,
    ResourceRevisionConflict,
    ResourceValidationError,
    InvalidResourceServiceCodeError,
    parse_resource_uri,
    validate_external_service_code,
)
from .file_contracts import (
    FileResourceTransport,
    FileEntry,
    FileListing,
    FileMutation,
    FileText,
)
from .web_transport import PublicHttpsContent, read_public_https_bytes

from app.document import register_internal_attachment_reader
async def read_internal_attachment(uri: str, agent_id: int, scope: "AgentManagementScope | None") -> dict[str, object]:
    from .browser import read_internal_attachment as read
    return await read(uri, agent_id, scope)

register_internal_attachment_reader(read_internal_attachment)

from app.document import register_document_import_reader
from .document_import import read_document_import_source
register_document_import_reader(read_document_import_source)

__all__ = [
    "resource_privileges",
    "review_resource",
    "review_calendar_event_label",
    "register_native_provider", "register_resource_aliases",
    "FileCatalogEntry", "annotate_catalogue_entry", "reconcile_catalogue_root_titles",
    "record_resource_description",
    "ResourceAnalysis", "resource_analysis",
    "WebMetadata", "web_metadata",
    "file_share_service",
    "available_bridges",
    "builtin_file_indexing_modes",
    "prepare_plugin_file_share_bridges",
    "register",
    "FileShareBridge",
    "FileShareBridgeInfo",
    "FileShareParamInfo",
    "FileTransport",
    "ShareableFileTransport",
    "StreamingFileTransport",
    "MessengerFileTransport",
    "FilePathError",
    "join_file_references",
    "normalize_transport_reference",
    "normalize_file_reference",
    "transfer",
    "NATIVE_RESOURCE_SCHEMES",
    "PROTOCOL_SCHEMES",
    "FUTURE_RESOURCE_SCHEMES",
    "RESERVED_TOOL_CODES",
    "SYSTEM_SERVICE_CODES",
    "ResourceCapability",
    "DeliveredResource",
    "MaterializedResource",
    "ResourceContext",
    "require_document_source_scope",
    "resource_accessible",
    "accessible_resource_info",
    "ResourceDescriptor",
    "ResourceListing",
    "ResourceMutation",
    "ResourceSchemeDescription",
    "ResourceSearchHit",
    "ResourceSearchResult",
    "ResourceRead",
    "ResourceTransfer",
    "ResourceUri",
    "ResourceUriError",
    "ResourceRevisionConflict",
    "ResourceValidationError",
    "InvalidResourceServiceCodeError",
    "FileResourceTransport",
    "FileEntry",
    "FileListing",
    "FileMutation",
    "FileText",
    "PublicHttpsContent",
    "read_public_https_bytes",
    "list_schemes",
    "materialize_resource",
    "deliver_resource_to_messenger",
    "preferred_local_resource_uri",
    "parse_resource_uri",
    "resource_append",
    "resource_copy",
    "resource_create",
    "recover_native_file_creation",
    "resource_delete",
    "resource_info",
    "resource_list",
    "resource_move",
    "resource_read",
    "resource_rename",
    "resource_edit",
    "resource_search",
    "resource_write",
    "validate_external_service_code",
]

from .web_preview import WebMetadata, web_metadata

from .web_preview import document_web_preview as document_web_preview
from .web_preview import document_web_image
from .document_facade import prepared_resource, purge_prepared_files
from .document_rag_cache import document_rag_cache
from .document_retrieval import register_document_retriever
from .galaris_provider import (
    register_calendar_resource_provider,
    register_code_resource_provider,
    register_contact_resource_provider,
    register_topic_resource_provider,
)
__all__ += ["prepared_resource"]
__all__ += ["purge_prepared_files"]
__all__ += ["document_rag_cache"]
__all__ += ["register_document_retriever"]
__all__ += ["register_code_resource_provider", "register_contact_resource_provider",
            "register_calendar_resource_provider", "register_topic_resource_provider"]
from core.preview import register_web_image_provider

register_web_image_provider(document_web_image)

from .planner_adapter import register_planner_inventory_adapter

register_planner_inventory_adapter()
__all__ += ["FileIndexRun", "FileObservationRepair", "indexing_tick", "repair_tick", "start_index_run", "cancel_index_run", "prune_index_history", "refresh_known_tick"]

from .enrichment import descriptor_version, pending_enrichments, apply_enrichment, FileCatalogueEnrichmentPort
__all__ += ["descriptor_version", "pending_enrichments", "apply_enrichment", "FileCatalogueEnrichmentPort"]
