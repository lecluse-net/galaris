"""
Shared application utilities.
"""

from . import search_terms
from .yaml import (
    YAMLProcessor,
    YAMLValidationError,
    YAMLProcessingError,
    deep_merge,
    yaml_update,
    load_yaml_file,
    validate_schema,
    load_and_validate,
)
from .encryption import (
    EncryptionService,
    SECRET_MASK,
    encrypt_value,
    decrypt_value,
    encrypt_mapping_values,
    decrypt_mapping_values,
    mask_mapping_values,
    get_encryption_service,
)
from .router_loader import include_routers
from .openapi import generate_filtered_openapi, is_not_internal_path, is_not_internal_tag
from .jsonutil import as_dict, as_list
from .countries import country_from_localization
from .contact_detection import DetectedContactInfo, detect_contact_infos, prepare_contact_detection
from .contact_keys import normalize_contact_coordinate
from .temporal import TemporalAnchor
from .calendar import local_timezone_name, month_bounds
from .transfers import DEFAULT_DOWNLOAD_BYTES, copy_download, read_buffered_file
from .thread_io import complete_await, complete_io
from .http_buffer import post_buffered, read_response
from .http_range import iter_http_range
from .http_multipart import post_multipart_file
from .media import AudioEncodingError, encode_audio_mp3
from .byte_budget import BufferedAdmissionDeferred, ByteBudget, buffered_io_budget

from .rich_text import (
    ContentProfile,
    HtmlNode,
    RichTextError,
    attachment_reference,
    archived_document_html,
    convert_to_html,
    convert_legacy_to_html,
    html_blocks,
    image_references,
    normalize_html,
    parse_html,
    read_html_page,
    repair_html_structure,
    replace_visible_text,
    visible_text,
    valid_link,
)
from .editorial_client import require_editorial_client
from .resource_summary import (
    normalize_source as normalize_summary_source,
    change_percent as summary_change_percent,
    changed_characters as summary_changed_characters,
    needs_summary as needs_resource_summary,
)
from .source_files import source_code_media_type, source_code_response_headers
from .resource_uri import (
    FUTURE_RESOURCE_SCHEMES,
    NATIVE_RESOURCE_SCHEMES,
    PROTOCOL_SCHEMES,
    RESERVED_TOOL_CODES,
    RESOURCE_SCHEME_PATTERN,
    SYSTEM_SERVICE_CODES,
    InvalidResourceServiceCodeError,
    ResourceRevisionConflict,
    ResourceUri,
    ResourceUriError,
    ResourceValidationError,
    parse_resource_uri,
    validate_external_service_code,
)

__all__ = [
    "search_terms",
    "FUTURE_RESOURCE_SCHEMES",
    "NATIVE_RESOURCE_SCHEMES",
    "PROTOCOL_SCHEMES",
    "RESERVED_TOOL_CODES",
    "RESOURCE_SCHEME_PATTERN",
    "SYSTEM_SERVICE_CODES",
    "InvalidResourceServiceCodeError",
    "ResourceRevisionConflict",
    "ResourceUri",
    "ResourceUriError",
    "ResourceValidationError",
    "parse_resource_uri",
    "validate_external_service_code",
    "DetectedContactInfo",
    "normalize_contact_coordinate",
    "detect_contact_infos",
    "prepare_contact_detection",
    "country_from_localization",
    "TemporalAnchor",
    "ContentProfile",
    "HtmlNode",
    "RichTextError",
    "attachment_reference",
    "archived_document_html",
    "convert_to_html",
    "convert_legacy_to_html",
    "html_blocks",
    "image_references",
    "normalize_html",
    "parse_html",
    "read_html_page",
    "repair_html_structure",
    "replace_visible_text",
    "visible_text",
    "valid_link",
    "require_editorial_client",
    "source_code_media_type",
    "source_code_response_headers",
    "complete_io",
    "complete_await",
    "post_buffered",
    "post_multipart_file",
    "AudioEncodingError",
    "encode_audio_mp3",
    "read_response",
    "iter_http_range",
    "BufferedAdmissionDeferred",
    "ByteBudget",
    "buffered_io_budget",
    "DEFAULT_DOWNLOAD_BYTES",
    "copy_download",
    "read_buffered_file",
    "YAMLProcessor",
    "YAMLValidationError",
    "YAMLProcessingError",
    "deep_merge",
    "yaml_update",
    "load_yaml_file",
    "validate_schema",
    "load_and_validate",
    "EncryptionService",
    "SECRET_MASK",
    "encrypt_value",
    "decrypt_value",
    "encrypt_mapping_values",
    "decrypt_mapping_values",
    "mask_mapping_values",
    "get_encryption_service",
    "include_routers",
    "generate_filtered_openapi",
    "is_not_internal_path",
    "is_not_internal_tag",
    "as_dict",
    "as_list",
    "local_timezone_name",
    "month_bounds",
    "normalize_summary_source",
    "summary_change_percent",
    "summary_changed_characters",
    "needs_resource_summary",
]
