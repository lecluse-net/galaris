"""Retire legacy managed assignments in the Python compatibility schema."""

from pathlib import Path

from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession

from core.dbadmin import DbAdminReconciler, DbAdminRegistry


async def retire_managed_assignments(session: AsyncSession) -> None:
    sql = Path(__file__).with_name("retirement.sql").read_text(encoding="utf-8")
    for statement in sql.split(";"):
        if statement.strip():
            await session.execute(text(statement))


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_reconciler(
        DbAdminReconciler(
            key="app.harnesses.retire_managed_assignments",
            handler=retire_managed_assignments,
        )
    )
