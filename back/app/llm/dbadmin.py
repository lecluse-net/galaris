"""Activate the compiled LLM contributions and refresh the hybrid parameter cache."""

from __future__ import annotations

from typing import TYPE_CHECKING

from core.dbadmin import DbAdminDatasetResult, DbAdminRegistry
from core.params import params_service

if TYPE_CHECKING:
    from sqlalchemy.ext.asyncio import AsyncSession


async def _reload_runtime_params(_session: AsyncSession, _result: DbAdminDatasetResult) -> None:
    await params_service.refresh()


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_native_datasets(
        "app.llm", after_commit=lambda key: _reload_runtime_params if key == "app.llm.current_profile" else None,
    )
    registry.register_native_actions("app.llm.profiles")
    registry.register_native_actions("app.llm.journal")
