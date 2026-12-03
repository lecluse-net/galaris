"""Capture a synthetic role override for the native ENUM contract tests."""

from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncConnection

from core.dbadmin._internal.enums import EnumContext


async def enum_context(connection: AsyncConnection) -> EnumContext:
    database, login, role = (await connection.execute(text(
        "SELECT pg_catalog.current_database(), session_user, pg_catalog.current_setting('role')"
    ))).one()
    return {"database_name": str(database), "login": str(login), "role": str(role)}
