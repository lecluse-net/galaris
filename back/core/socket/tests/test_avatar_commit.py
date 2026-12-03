"""The owning User mutation wakes the native Socket.IO listener after commit."""

import asyncio

import asyncpg
import pytest

from core import settings
from core.database import get_db_session
from core.user import user_service
from core.user.models import User


@pytest.mark.asyncio
@pytest.mark.usefixtures("committed_database")
async def test_user_avatar_upload_and_remove_publish_committed_invalidation() -> None:
    async with get_db_session() as db:
        user = User(email="socket-avatar@example.test", hashed_password="unused", is_active=True)
        db.add(user)
        await db.commit()
        owner_id = user.id

    assert settings.POSTGRES_DB.startswith("test_concurrency_")
    connection = await asyncpg.connect(
        host=settings.POSTGRES_HOST, port=settings.POSTGRES_PORT, database=settings.POSTGRES_DB,
        user=settings.POSTGRES_USER, password=settings.POSTGRES_PASSWORD,
        timeout=4,
    )
    notices: asyncio.Queue[str] = asyncio.Queue()

    def received(_connection: asyncpg.Connection, _pid: int, _channel: str, payload: str) -> None:
        notices.put_nowait(payload)

    try:
        await connection.add_listener("galaris_user_avatar", received)
        async with get_db_session():
            with pytest.raises(user_service.InvalidAvatarContentError):
                await user_service.update_avatar(owner_id, b"wrong", "image/png")
            stored = await user_service.update_avatar(owner_id, b"\x89PNG\r\n\x1a\nsynthetic", "image/png")
            assert stored is not None
        assert await asyncio.wait_for(notices.get(), 3) == str(owner_id)
        assert (await connection.fetchval("SELECT avatar_key FROM users WHERE id=$1", owner_id)) == stored.avatar_key

        async with get_db_session():
            removed = await user_service.delete_avatar(owner_id)
            assert removed is not None
        assert await asyncio.wait_for(notices.get(), 3) == str(owner_id)
        assert (await connection.fetchval("SELECT avatar_key FROM users WHERE id=$1", owner_id)) is None
        assert notices.empty()
    finally:
        await connection.close()
