"""Source-authorized, bounded document retrieval through the existing file tool."""

from pathlib import Path
from tempfile import TemporaryDirectory
from typing import Any, Literal

from core.document import OFFICE_EXTENSIONS, PreparedDocument
from core.util import DEFAULT_DOWNLOAD_BYTES
from .document_retrieval import RetrievedDocument, retrieve_document
from .resource_contracts import ResourceContext, ResourceDescriptor, ResourceSearchHit, ResourceSearchResult
from .resource_uri import ResourceUri


DOCUMENTARY_EXTENSIONS = OFFICE_EXTENSIONS | {'.pdf', '.md', '.html', '.htm', '.epub', '.txt', '.csv', '.tsv', '.json', '.xml'}


def supports_document_search(info: ResourceDescriptor) -> bool:
    return (info.media_type.split(';', 1)[0] == 'application/pdf' or info.media_type.startswith('text/')
            or Path(info.name).suffix.lower() in DOCUMENTARY_EXTENSIONS)


def _validate_query(query: str, cursor: str | None) -> str:
    query = query.strip()
    if not 1 <= len(query) <= 8000:
        raise ValueError('Document search requires a non-empty query of at most 8000 characters')
    if cursor:
        raise ValueError('Single-file search returns one bounded file hit; refine the query instead of using a cursor')
    return query


def _require_document_reader(info: ResourceDescriptor) -> None:
    if not supports_document_search(info):
        raise NotImplementedError('This file has no documentary text reader; use file_read or its specialized media tool')


async def search_https_document(
    ctx: ResourceContext, reference: ResourceUri, query: str, *, mode: Literal['text', 'semantic'],
    cursor: str | None = None,
) -> ResourceSearchResult:
    from .document_facade import prepared_https_snapshot
    from .resource_service import materialize_https_snapshot

    query = _validate_query(query, cursor)
    with TemporaryDirectory(prefix='document-source-') as temporary:
        source = Path(temporary) / 'input'
        info = await materialize_https_snapshot(reference, source, max_bytes=DEFAULT_DOWNLOAD_BYTES)
        _require_document_reader(info)
        async with prepared_https_snapshot(ctx, info, source) as document:
            selection = await retrieve_document(document, query, token_budget=1800,
                cache=None, use_embeddings=mode == 'semantic')
            return _search_result(info, document, selection, query, mode)


async def search_document(
    ctx: ResourceContext, info: ResourceDescriptor, query: str, *, mode: Literal['text', 'semantic'],
    cursor: str | None = None,
) -> ResourceSearchResult:
    from .document_facade import prepared_resource
    from .document_rag_cache import document_rag_cache
    from .resource_service import resource_info

    query = _validate_query(query, cursor)
    _require_document_reader(info)
    fields = {'name', 'media_type', 'size', 'revision', 'checksum', 'etag', 'modified_at'}
    async with prepared_resource(ctx, info.uri) as (document, _directory):
        # Lexical requests never replace an existing semantic generation or call
        # an embedding provider. Semantic requests share the source-owned cache.
        cache = await document_rag_cache(ctx, info.uri, document.sha256) if mode == 'semantic' else None
        selection = await retrieve_document(document, query, token_budget=1800,
            cache=cache, use_embeddings=mode == 'semantic')
        after = await resource_info(ctx, info.uri)
        if after.model_dump(include=fields) != info.model_dump(include=fields):
            raise ValueError('Document changed during search; read current metadata and retry')
        return _search_result(after, document, selection, query, mode)


def _search_result(
    info: ResourceDescriptor, document: PreparedDocument, selection: RetrievedDocument,
    query: str, mode: Literal['text', 'semantic'],
) -> ResourceSearchResult:
    coverage: dict[str, Any] = {
        **document.coverage(), 'source_sha256': document.sha256,
        'indexed_passages': selection.indexed_passages,
        'selected_passages': selection.selected_passages,
        'selected_pages': list(selection.selected_pages), 'exhaustive': False,
        'offset_unit': 'character', 'warnings': list(selection.warnings),
        'full_analysis_tool': 'document_analyze',
    }
    degraded = mode == 'semantic' and selection.mode == 'lexical'
    return ResourceSearchResult(uri=info.uri, query=query, mode=mode,
        hits=[ResourceSearchHit(resource=info, excerpt=' '.join(selection.warnings),
            passages=[{'page': passage.page, 'start': passage.start, 'end': passage.end,
                       'text': passage.text, 'kind': passage.kind} for passage in selection.passages],
            retrieval_sources=['document-rag'], source_refs=[info.uri])] if selection.passages else [],
        retrieval_mode=selection.mode, degraded=degraded,
        degradation_reason='; '.join(selection.warnings) if degraded else None,
        relevance_status='matched' if selection.passages else 'no_sufficient_evidence',
        index_coverage=coverage, truncated=False)
