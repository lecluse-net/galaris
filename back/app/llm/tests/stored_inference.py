"""Reproduce the serialized admission of an older inference worker."""

from uuid import UUID

from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.llm.models import LLMInference


async def remove_admission_flags(
    database: async_sessionmaker[AsyncSession], inference_id: UUID, *flags: str,
) -> None:
    async with database.begin() as writer:
        row = await writer.get(LLMInference, inference_id)
        assert row is not None and row.status == "prepared"
        assert any(row.request.get(field) for field in flags)
        row.request = {field: value for field, value in row.request.items() if field not in flags}
