"""Bind trusted archive contributions to the host Document format registry."""

from collections.abc import Callable
from dataclasses import dataclass, replace

from app.document.formats import DocumentFormatDefinition, PluginDocumentEditor, prepare_plugin_document_formats
from app.document.native_codecs import prepare_native_document_format
from app.document.wasm_codec import prepare_wasm_document_format
from app.file_share import FileShareBridge, prepare_plugin_file_share_bridges
from app.file_share.native_http_files import prepare_native_http_files
from app.llm.native_provider_profile import validate_native_provider_profile
from app.llm.provider_catalog import ProviderProfile, prepare_plugin_providers
from app.plugin.bundles import Bundle
from app.plugin.contracts import ConverterContribution, DocumentContribution, FileShareProtocolContribution, ProviderContribution
from app.plugin.native_preview import prepare_wasm_preview
from app.plugin.runtime import register_runtime
from core.preview import PreviewConverter
from core.preview.conversion import prepare_plugin_converters

@dataclass(frozen=True, slots=True)
class _PreparedRelease:
    documents: tuple[DocumentFormatDefinition, ...]
    profiles: tuple[ProviderProfile, ...]
    converters: tuple[PreviewConverter, ...]
    file_share_bridges: tuple[FileShareBridge, ...]

_loaded: dict[str, _PreparedRelease] = {}


def _load_format(bundle: Bundle, contribution: DocumentContribution) -> DocumentFormatDefinition:
    if (wasm := contribution.wasm) is not None:
        definition = prepare_wasm_document_format(
            contribution.code, bundle.manifest.code, contribution.version,
            bundle.assets[contribution.path], bundle.assets[contribution.initial_path],
            media_type=wasm.media_type, source_extension=wasm.source_extension,
            max_input_bytes=wasm.max_input_bytes, max_text_bytes=wasm.max_text_bytes,
            qualified=bundle.wasm_qualified,
        )
    else:
        definition = prepare_native_document_format(
            contribution.code, bundle.manifest.code, contribution.version, bundle.assets[contribution.path],
        )
    return replace(definition, plugin_editor=PluginDocumentEditor(
        module_url=f"/api/plugins/assets/{bundle.digest}/{contribution.code}.mjs",
        label=contribution.label.model_dump(),
    ))


def _load_profile(bundle: Bundle, contribution: ProviderContribution) -> ProviderProfile:
    definition = validate_native_provider_profile(bundle.assets[contribution.path])
    return ProviderProfile(
        code=contribution.code, display_name=contribution.label.en, provider_type="openai_compatible",
        auth_type=definition.auth_type, base_url=definition.base_url, token_url=None,
        documentation_url="", icon="smart_toy", color="solaire-blue", native_chat_completions=True,
    )


def _load_converter(bundle: Bundle, contribution: ConverterContribution) -> PreviewConverter:
    if contribution.wasm is None:
        raise ValueError("The preview converter requires a WebAssembly module")
    return prepare_wasm_preview(
        contribution.code, bundle.manifest.version, bundle.assets[contribution.path], contribution.wasm,
        qualified=bundle.wasm_qualified,
    )


def _load_file_share_bridge(bundle: Bundle, contribution: FileShareProtocolContribution) -> FileShareBridge:
    return prepare_native_http_files(contribution.code, contribution.label.en, bundle.assets[contribution.path])


def _prepare(bundles: tuple[Bundle, ...]) -> Callable[[], None]:
    candidate: dict[str, _PreparedRelease] = {}
    for bundle in bundles:
        if bundle.manifest.legacy_executable:
            raise ValueError("The plugin requires the retired Python execution contract")
        prepared = _loaded.get(bundle.digest)
        if prepared is None:
            prepared = _PreparedRelease(
                tuple(_load_format(bundle, item) for item in bundle.manifest.contributions if isinstance(item, DocumentContribution)),
                tuple(_load_profile(bundle, item) for item in bundle.manifest.contributions if isinstance(item, ProviderContribution)),
                tuple(_load_converter(bundle, item) for item in bundle.manifest.contributions if isinstance(item, ConverterContribution)),
                tuple(_load_file_share_bridge(bundle, item) for item in bundle.manifest.contributions if isinstance(item, FileShareProtocolContribution)),
            )
        candidate[bundle.digest] = prepared
    promote_formats = prepare_plugin_document_formats(item for release in candidate.values() for item in release.documents)
    promote_providers = prepare_plugin_providers(item for release in candidate.values() for item in release.profiles)
    promote_converters = prepare_plugin_converters(item for release in candidate.values() for item in release.converters)
    promote_file_share = prepare_plugin_file_share_bridges(item for release in candidate.values() for item in release.file_share_bridges)

    def promote() -> None:
        global _loaded
        promote_formats()
        promote_providers()
        promote_converters()
        promote_file_share()
        _loaded = candidate

    return promote


def configure_plugin_runtime() -> None:
    register_runtime(_prepare)
