"""Temporary read-only relay for the Rust directory while Python owns the reverse socket."""
from __future__ import annotations

import asyncio
import base64
import hashlib
import hmac
import json
from collections.abc import Callable
from contextvars import Context
from typing import Any, Literal, Protocol, cast

import asyncpg  # pyright: ignore[reportMissingTypeStubs]
from cryptography.fernet import Fernet, InvalidToken
from loguru import logger
from pydantic import BaseModel, ConfigDict, Field, ValidationError
from sqlalchemy import text

from core import settings
from core.database import engine, get_db_session
from .client import hub


class Read(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)
    nonce: str = Field(pattern=r"^[a-f0-9]{32}$")
    reply: str = Field(pattern=r"^onebot_reply_[a-f0-9]{32}$")
    connection: int
    service: int
    agent: int
    platform: str
    user: str
    binding: str = Field(pattern=r"^[a-f0-9]{64}$")
    action: Literal["get_login_info", "get_friend_list", "get_group_list", "get_group_member_list"]
    group: str | None


def cipher(master: str) -> Fernet:
    if not master:
        raise ValueError("Missing encryption key")
    key = hmac.digest(master.encode(), b"galaris-onebot-directory-v1", "sha256")
    return Fernet(base64.urlsafe_b64encode(key))


async def handle(request: Read, key: Fernet) -> None:
    from app.messenger import is_kind_enabled, resolve_messenger_configuration

    if not is_kind_enabled("one_bot"):
        return
    if (request.platform, request.user, request.connection, request.binding) not in hub.adapters:
        return
    if (request.action == "get_group_member_list") != bool(request.group):
        return
    async with get_db_session():
        account = await resolve_messenger_configuration(request.connection, expected_service="one_bot")
        token = str(account.params.get("token") or "")
        if (not token or account.agent_id != request.agent or account.service_id != request.service
                or account.settings.get("platform") != request.platform
                or str(account.params.get("user_id") or "") != request.user
                or not hmac.compare_digest(hashlib.sha256(token.encode()).hexdigest(), request.binding)):
            return
    result = await hub.call(
        request.platform, request.user, request.action,
        {"group_id": request.group} if request.group else {},
        connection_id=request.connection, token=token,
    )
    packet = json.dumps({"nonce": request.nonce, "response": result}, ensure_ascii=False,
                        separators=(",", ":"), allow_nan=False).encode()
    if len(packet) > 1_049_000:
        return
    sealed = key.encrypt(packet).decode("ascii")
    parts = [sealed[start:start + 7000] for start in range(0, len(sealed), 7000)]
    payloads = [f"{i}:{len(parts)}:{chunk}" for i, chunk in enumerate(parts)]
    async with engine.begin() as db:
        await db.execute(text(
            "SELECT pg_notify(:channel, chunk) FROM unnest(CAST(:parts AS text[])) "
            "WITH ORDINALITY AS parts(chunk, seq) ORDER BY seq"
        ), {"channel": request.reply, "parts": payloads})


class Listener(Protocol):
    async def add_listener(self, channel: str, callback: Callable[[object, int, str, str], None]) -> None: ...
    def is_closed(self) -> bool: ...
    def terminate(self) -> None: ...


async def _serve(listener: Listener, key: Fernet) -> None:
    queue = asyncio.Queue[Read](maxsize=32)
    seen: dict[str, float] = {}

    def receive(_db: object, _pid: int, _channel: str, payload: str) -> None:
        try:
            request = Read.model_validate_json(key.decrypt(payload.encode(), ttl=10))
        except (InvalidToken, ValidationError):
            return
        now = asyncio.get_running_loop().time()
        while seen and seen[next(iter(seen))] < now:
            del seen[next(iter(seen))]
        if request.nonce in seen or len(seen) >= 4096 or queue.full():
            return
        seen[request.nonce] = now + 15
        queue.put_nowait(request)

    async def worker() -> None:
        while True:
            request = await queue.get()
            try:
                async with asyncio.timeout(7):
                    await handle(request, key)
            except Exception as error:
                logger.warning("OneBot directory relay failed: {}", type(error).__name__)
            finally:
                queue.task_done()

    await listener.add_listener("galaris_onebot_reads", receive)
    async with asyncio.TaskGroup() as group:
        workers = [group.create_task(worker()) for _ in range(4)]
        while not listener.is_closed():
            await asyncio.sleep(1)
        for task in workers:
            task.cancel()


async def _listen() -> None:
    url = engine.url.set(drivername="postgresql").render_as_string(hide_password=False)
    while True:
        try:
            key = cipher(settings.ENCRYPTION_MASTER_KEY)
            # LISTEN is session-scoped. Never return the connection to the HTTP pool.
            listener = cast(Listener, await cast(Any, asyncpg).connect(
                url, timeout=3, server_settings={"application_name": "onebot-directory"},
            ))
            try:
                await _serve(listener, key)
            finally:
                listener.terminate()
        except Exception as error:
            logger.warning("OneBot directory listener unavailable: {}", type(error).__name__)
        await asyncio.sleep(2)


_listener: asyncio.Task[None] | None = None


def start() -> None:
    global _listener
    if _listener is None or _listener.done():
        _listener = asyncio.create_task(_listen(), context=Context(), name="onebot-directory")


async def stop_if_idle() -> None:
    global _listener
    if hub.adapters or _listener is None:
        return
    task, _listener = _listener, None
    task.cancel()
    await asyncio.gather(task, return_exceptions=True)
