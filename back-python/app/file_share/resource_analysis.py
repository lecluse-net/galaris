"""Reuse file analysis only for the authorized materialization and equivalent inputs."""

import asyncio
from collections.abc import AsyncGenerator
from contextlib import asynccontextmanager
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
from urllib.parse import urlsplit
from uuid import UUID
from weakref import WeakValueDictionary

from app.memory import SourceMemoryDocument
from app.memory.facade import MEDIA_ANALYSIS_SOURCE, media_analysis_sources, read_media_analysis, record_media_analysis

from .fingerprinting import hash_materialized_file
from .resource_contracts import MaterializedResource, ResourceContext
from .resource_observation import suspend_observations

_active: WeakValueDictionary[str, asyncio.Lock] = WeakValueDictionary()


@dataclass(frozen=True, slots=True)
class ResourceAnalysis:
    context: ResourceContext
    source: MaterializedResource
    operation: str
    key: str
    source_digests: tuple[tuple[str, str], ...]

    async def read(self) -> str | None:
        result = await read_media_analysis(self.context.agent_id, self.key)
        if result is not None:
            await self._assert_sources()
        return result

    async def save(self, result: str, *, text: str | None = None) -> None:
        content = result if text is None else text
        if not content.strip():
            return
        await self._assert_sources()
        # Signed URLs must never become Memory metadata or links.
        sources = {} if any(urlsplit(uri).query for uri, _ in self.source_digests) else dict(self.source_digests)
        await record_media_analysis(SourceMemoryDocument(
            source_kind=MEDIA_ANALYSIS_SOURCE, source_ref=self.key,
            owner_agent_id=self.context.agent_id, memory_item_id=None,
            title=f"{self.source.name or 'Media'} · {self.operation}",
            content=content, filename="", keywords=(), media_type="text/plain",
            metadata={"runtime": self.context.runtime, "sources": sources,
                      "result": result, "operation": self.operation},
        ))

    async def _assert_sources(self) -> None:
        from . import resource_info

        with suspend_observations():
            for uri, _ in self.source_digests:
                descriptor = await resource_info(self.context, uri)
                if "read" not in descriptor.capabilities:
                    raise PermissionError("Media analysis source is no longer readable.")


@asynccontextmanager
async def resource_analysis(
    context: ResourceContext, source: MaterializedResource, path: Path, operation: str,
    *options: str | float | None,
    dependencies: tuple[tuple[MaterializedResource, Path], ...] = (),
) -> AsyncGenerator[ResourceAnalysis]:
    sources = ((source, path), *dependencies)
    fingerprints = [(item.uri, item.media_type, await hash_materialized_file(local)) for item, local in sources]
    request = json.dumps([1, context.agent_id, operation, fingerprints, options], ensure_ascii=False)
    key = hashlib.sha256(request.encode()).hexdigest()
    lock = _active.setdefault(key, asyncio.Lock())
    async with lock:
        yield ResourceAnalysis(context, source, operation, key, tuple((uri, digest) for uri, _, digest in fingerprints))


async def media_analysis_readable(item_id: UUID, agent_id: int) -> bool:
    from . import resource_info
    from .resource_uri import parse_resource_uri

    sources = await media_analysis_sources(item_id, agent_id)
    if sources is None:
        return False
    runtime, digests = sources
    context = ResourceContext(agent_id, runtime)
    with suspend_observations():
        for uri, digest in digests.items():
            try:
                info = await resource_info(context, uri, include_checksum=True)
                if "read" not in info.capabilities:
                    return False
                ref = parse_resource_uri(info.uri)
                immutable = ref.scheme == "chat" or (
                    ref.scheme in {"document", "data"} and len(ref.segments) == 3 and ref.segments[1] == "attachments"
                )
                if info.checksum != digest and not (info.checksum is None and immutable):
                    return False
            except Exception:
                return False
    return True
