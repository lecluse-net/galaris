"""Persistent, rotating sessions for browser and PWA clients."""

from __future__ import annotations

import hashlib
import secrets
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from typing import Annotated, Optional
from uuid import uuid4

from loguru import logger
from pydantic import Field, NonNegativeInt, TypeAdapter, ValidationError
from sqlalchemy import select, update
from sqlalchemy.orm import InstrumentedAttribute
from sqlalchemy.sql.elements import ColumnElement

from core import settings
from core.database import get_db, run_postgres_command
from core.native_runtime import RuntimeFeature, native_process, runtime_binary
from core.secrets import auth_secret_key

from .models import User, UserRefreshSession


class InvalidRefreshTokenError(Exception):
    """Raised when a refresh token cannot open a valid session."""


class RefreshTokenReplayError(InvalidRefreshTokenError):
    """Raised when a rotated token is reused outside the concurrency grace period."""


@dataclass(frozen=True, slots=True)
class RefreshRotation:
    """Result of a successful refresh-token rotation."""

    user: User
    token: str
    family: str


def _utcnow() -> datetime:
    return datetime.now(timezone.utc)


def _hash_token(token: str) -> str:
    return hashlib.sha256(token.encode("utf-8")).hexdigest()


_MICROSECOND = timedelta(microseconds=1)
_ROTATED_TOKEN = TypeAdapter[str](Annotated[str, Field(pattern=r"^[A-Za-z0-9_-]{43}$")])
_TOKEN_HASH = TypeAdapter[str](Annotated[str, Field(pattern=r"^[0-9a-f]{64}$")])
_PURGED_COUNT = TypeAdapter(NonNegativeInt)


def _read_native_credential(adapter: TypeAdapter[str], value: object) -> str:
    try:
        return adapter.validate_python(value, strict=True)
    except ValidationError:
        raise RuntimeError("The native refresh engine returned malformed credentials") from None


def _normalized_user_agent(user_agent: Optional[str]) -> Optional[str]:
    if not user_agent:
        return None
    return user_agent[:512]


def _new_expiry(now: datetime) -> datetime:
    return now + timedelta(days=settings.AUTH_REFRESH_TOKEN_EXPIRE_DAYS)


async def _active_user(user_id: int) -> Optional[User]:
    db = get_db()
    result = await db.execute(select(User).where(User.id == user_id))
    user = result.scalar_one_or_none()
    if user is None or not user.is_active:
        return None
    return user


async def _lock_user_sessions(user_id: int) -> User | None:
    """Serialize token creation/rotation/revocation with account changes.

    Lock the stable owner before reading mutable token rows. A lock on just the
    previous token cannot protect a replacement inserted by another transaction.
    The following statements get a fresh READ COMMITTED snapshot after waiting.
    """
    return await get_db().scalar(
        select(User).where(User.id == user_id).with_for_update()
        .execution_options(populate_existing=True)
    )


async def _lock_token_owner(token_hash: str) -> None:
    user_id = await get_db().scalar(
        select(UserRefreshSession.user_id)
        .where(UserRefreshSession.token_hash == token_hash)
    )
    if user_id is not None:
        await _lock_user_sessions(user_id)


async def _revoke_family(family_id: str, revoked_at: datetime) -> None:
    db = get_db()
    await db.execute(
        update(UserRefreshSession)
        .where(UserRefreshSession.family_id == family_id)
        .where(UserRefreshSession.revoked_at.is_(None))
        .values(revoked_at=revoked_at)
    )


async def create_refresh_session(
    user_id: int,
    user_agent: Optional[str] = None,
) -> str:
    """Create a new independently revocable browser session."""

    db = get_db()
    user = await _lock_user_sessions(user_id)
    if user is None or not user.is_active:
        raise InvalidRefreshTokenError("Refresh session user is inactive or missing")
    now = _utcnow()
    token = secrets.token_urlsafe(48)
    session = UserRefreshSession(
        user_id=user_id,
        family_id=str(uuid4()),
        token_hash=_hash_token(token),
        expires_at=_new_expiry(now),
        user_agent=_normalized_user_agent(user_agent),
    )
    db.add(session)
    await db.commit()
    logger.info("Created persistent browser session for user {}", user_id)
    return token


async def rotate_refresh_token(
    token: str,
    user_agent: Optional[str] = None,
) -> RefreshRotation:
    """Validate and rotate a refresh token, detecting reuse after a short grace."""

    binary = runtime_binary(RuntimeFeature.USER_REFRESH_ROTATION)
    if binary is None:
        raise RuntimeError("The native refresh engine is unavailable")
    db = get_db()
    user = None
    async with native_process(binary, "user-refresh-rotation") as process:
        await process.send({
            "token": token,
            "secret": auth_secret_key(),
            "grace_micros": settings.AUTH_REFRESH_TOKEN_REUSE_GRACE_SECONDS * 1_000_000,
        })
        lookup = await process.receive("lookup")
        token_hash = _read_native_credential(_TOKEN_HASH, lookup.get("token_hash"))
        await _lock_token_owner(token_hash)
        now = _utcnow()
        session = await db.scalar(
            select(UserRefreshSession)
            .where(UserRefreshSession.token_hash == token_hash)
            .with_for_update()
        )
        await process.send({"session": None if session is None else {
            "expires_in_micros": (session.expires_at - now) // _MICROSECOND,
            "revoked_age_micros": None if session.revoked_at is None else (now - session.revoked_at) // _MICROSECOND,
        }})
        outcome = await process.receive("unknown", "expired", "replay", "inspect_replacement", "inspect_owner")
        if session is not None and outcome["kind"] == "inspect_replacement":
            replacement_hash = _read_native_credential(_TOKEN_HASH, outcome.get("token_hash"))
            replacement = await db.scalar(
                select(UserRefreshSession)
                .where(UserRefreshSession.family_id == session.family_id)
                .where(UserRefreshSession.token_hash == replacement_hash)
                .where(UserRefreshSession.revoked_at.is_(None))
                .where(UserRefreshSession.expires_at > now)
            )
            user = await _active_user(session.user_id)
            await process.send({"replacement_exists": replacement is not None, "active_owner": user is not None})
            outcome = await process.receive("reuse", "replay")
        elif session is not None and outcome["kind"] == "inspect_owner":
            user = await _active_user(session.user_id)
            await process.send({"active_owner": user is not None})
            outcome = await process.receive("rotate", "inactive")
        if await process.wait():
            raise RuntimeError("The native refresh engine did not finish")

    kind = outcome["kind"]
    if session is None and kind == "unknown":
        raise InvalidRefreshTokenError("Unknown refresh token")
    if session is None:
        raise RuntimeError("The native refresh outcome requires a known session")
    if kind == "expired":
        if session.revoked_at is None:
            session.revoked_at = now
            await db.commit()
        raise InvalidRefreshTokenError("Expired refresh token")
    if kind in {"replay", "inactive"}:
        await _revoke_family(session.family_id, now)
        await db.commit()
        if kind == "replay":
            logger.warning(
                "Revoked browser session family after refresh-token replay for user {}",
                session.user_id,
            )
            raise RefreshTokenReplayError("Refresh token replay detected")
        raise InvalidRefreshTokenError("Refresh session user is inactive or missing")

    if kind not in {"rotate", "reuse"} or user is None:
        raise RuntimeError("The native refresh outcome has no active owner")
    replacement_token = _read_native_credential(_ROTATED_TOKEN, outcome.get("token"))
    if kind == "reuse":
        return RefreshRotation(user=user, token=replacement_token, family=session.family_id)

    replacement = UserRefreshSession(
        user_id=session.user_id,
        family_id=session.family_id,
        token_hash=_read_native_credential(_TOKEN_HASH, outcome.get("token_hash")),
        expires_at=_new_expiry(now),
        user_agent=_normalized_user_agent(user_agent) or session.user_agent,
    )
    session.last_used_at = now
    session.revoked_at = now
    db.add(replacement)
    await db.commit()
    return RefreshRotation(user=user, token=replacement_token, family=session.family_id)


async def family_for_token(token: str) -> str:
    family = await get_db().scalar(
        select(UserRefreshSession.family_id).where(UserRefreshSession.token_hash == _hash_token(token))
    )
    if family is None:
        raise InvalidRefreshTokenError("Unknown refresh token")
    return family


def active_family_clause(
    user_id: int | InstrumentedAttribute[int], family: str,
) -> ColumnElement[bool]:
    """Shared predicate for standalone and correlated access-token validation."""
    return (
        select(UserRefreshSession.id).where(
            UserRefreshSession.user_id == user_id,
            UserRefreshSession.family_id == family,
            UserRefreshSession.revoked_at.is_(None),
            UserRefreshSession.expires_at > _utcnow(),
        ).exists()
    )


async def is_family_active(user_id: int, family: str) -> bool:
    return bool(await get_db().scalar(select(active_family_clause(user_id, family))))


async def revoke_refresh_token(token: str) -> bool:
    """Revoke the complete session family represented by one refresh token."""

    db = get_db()
    await _lock_token_owner(_hash_token(token))
    result = await db.execute(
        select(UserRefreshSession).where(
            UserRefreshSession.token_hash == _hash_token(token)
        )
    )
    session = result.scalar_one_or_none()
    if session is None:
        return False

    await _revoke_family(session.family_id, _utcnow())
    await db.commit()
    logger.info("Revoked persistent browser session for user {}", session.user_id)
    return True


async def revoke_all_user_sessions(user_id: int, *, preserve_family: str | None = None) -> None:
    """Revoke every persistent browser session belonging to a user."""

    db = get_db()
    await _lock_user_sessions(user_id)
    statement = (
        update(UserRefreshSession)
        .where(UserRefreshSession.user_id == user_id)
        .where(UserRefreshSession.revoked_at.is_(None))
        .values(revoked_at=_utcnow())
    )
    if preserve_family is not None:
        statement = statement.where(UserRefreshSession.family_id != preserve_family)
    await db.execute(statement)
    await db.commit()
    logger.info("Revoked all persistent browser sessions for user {}", user_id)


async def purge_expired_sessions(*, preview: bool = False, batch_size: int = 500) -> int:
    """Prune tokens seven days after expiry; unexpired replay evidence survives.

    Rotation rejects expiry before replay handling. Keeping expired ancestors
    cannot revoke a family and would make continuously rotated families unbounded.
    """
    binary = runtime_binary(RuntimeFeature.USER_SESSION_RETENTION)
    if binary is None:
        raise RuntimeError("The native browser session retention runtime is unavailable")
    limit = max(1, min(batch_size, 500))
    result = await run_postgres_command(binary, "user-purge-sessions", {
        "checked_at": _utcnow().isoformat(),
        "batch_size": limit,
        "preview": preview,
    })
    try:
        count = _PURGED_COUNT.validate_json(result, strict=True)
    except ValidationError:
        raise RuntimeError("The native session retention runtime returned an invalid count") from None
    if count > limit:
        raise RuntimeError("The native session retention runtime exceeded the batch size")
    return count
