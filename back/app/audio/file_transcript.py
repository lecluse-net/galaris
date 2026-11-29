"""Shared Memory representation of speech decoded from a file."""

from collections.abc import AsyncGenerator
from contextlib import asynccontextmanager
from dataclasses import dataclass
from pathlib import Path

from pydantic import TypeAdapter

from app.file_share import MaterializedResource, ResourceAnalysis, ResourceContext, resource_analysis

from .summary_service import TranscriptSegment

_SEGMENTS = TypeAdapter(list[TranscriptSegment])


@dataclass(frozen=True, slots=True)
class FileTranscriptMemory:
    analysis: ResourceAnalysis

    async def read(self) -> list[TranscriptSegment] | None:
        cached = await self.analysis.read()
        return _SEGMENTS.validate_json(cached) if cached is not None else None

    async def save(self, segments: list[TranscriptSegment]) -> None:
        parts = [segment.transcript.strip() for segment in segments]
        if parts and all(parts):
            await self.analysis.save(_SEGMENTS.dump_json(segments).decode(), text="\n\n".join(parts))


@asynccontextmanager
async def file_transcript_memory(
    context: ResourceContext, source: MaterializedResource, path: Path,
    language: str, max_duration_seconds: float | None = None,
) -> AsyncGenerator[FileTranscriptMemory]:
    async with resource_analysis(context, source, path, "audio_transcribe", language, max_duration_seconds) as analysis:
        yield FileTranscriptMemory(analysis)
