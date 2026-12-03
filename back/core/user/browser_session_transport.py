"""Use the Rust browser-session transaction at the HTTP route boundary."""

from pathlib import Path
from typing import Annotated, Literal

from loguru import logger
from pydantic import BaseModel, ConfigDict, Field, TypeAdapter, ValidationError
from sqlalchemy.ext.asyncio import AsyncEngine, AsyncSession

from core import settings
from core.database import run_postgres_command
from core.native_runtime import RuntimeFeature, runtime_binary
from core.secrets import auth_secret_key

from . import refresh_session_service as legacy
from .auth_service import AccessTokenSubject


class _Rotated(BaseModel):
    model_config = ConfigDict(extra="forbid", hide_input_in_errors=True)

    kind: Literal["rotated", "reused"]
    user: AccessTokenSubject
    family: str
    token: str = Field(pattern=r"^[A-Za-z0-9_-]{43}$", repr=False)


class _Rejected(BaseModel):
    model_config = ConfigDict(extra="forbid", hide_input_in_errors=True)

    kind: Literal["unknown", "expired", "replay", "inactive"]


_ROTATION = TypeAdapter(Annotated[_Rotated | _Rejected, Field(discriminator="kind")])
_REVOKED = TypeAdapter(bool)


def _request_runtime(db: AsyncSession) -> Path | None:
    # These independent SQLx transactions are only entered by HTTP handlers
    # that have not written into the request session. A session attached to an
    # externally managed connection (e.g. savepoint tests) must stay with its
    # transaction owner. The old runtime stays usable under dev hot reload.
    if not isinstance(db.bind, AsyncEngine) or db.bind.url.database != settings.POSTGRES_DB:
        return None
    return runtime_binary(RuntimeFeature.USER_BROWSER_SESSIONS)


async def rotate(db: AsyncSession, token: str, user_agent: str | None) -> legacy.RefreshRotation | _Rotated:
    binary = _request_runtime(db)
    if binary is None:
        return await legacy.rotate_refresh_token(token, user_agent)
    frame = await run_postgres_command(binary, "user-browser-sessions", {
        "kind": "rotate", "token": token, "user_agent": user_agent,
        "signing_key": auth_secret_key(),
        "expiry_days": settings.AUTH_REFRESH_TOKEN_EXPIRE_DAYS,
        "grace_seconds": settings.AUTH_REFRESH_TOKEN_REUSE_GRACE_SECONDS,
    }, timeout=30)
    try:
        outcome = _ROTATION.validate_json(frame, strict=True)
    except ValidationError:
        raise RuntimeError("The native browser session returned an invalid rotation result") from None
    if isinstance(outcome, _Rotated):
        return outcome
    if outcome.kind == "replay":
        logger.warning("Revoked a browser session family after refresh-token replay")
        raise legacy.RefreshTokenReplayError("Refresh token replay detected")
    message = {
        "unknown": "Unknown refresh token",
        "expired": "Expired refresh token",
        "inactive": "Refresh session user is inactive or missing",
    }[outcome.kind]
    raise legacy.InvalidRefreshTokenError(message)


async def revoke(db: AsyncSession, token: str) -> bool:
    binary = _request_runtime(db)
    if binary is None:
        return await legacy.revoke_refresh_token(token)
    frame = await run_postgres_command(binary, "user-browser-sessions", {"kind": "revoke", "token": token}, timeout=30)
    try:
        return _REVOKED.validate_json(frame, strict=True)
    except ValidationError:
        raise RuntimeError("The native browser session returned an invalid revocation result") from None
