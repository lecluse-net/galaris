"""TOTP multi-factor authentication and one-time recovery codes."""

from __future__ import annotations

import asyncio
import base64
import secrets
import time
from collections.abc import Sequence
from typing import Annotated, TypedDict
from urllib.parse import quote

from pydantic import Field, TypeAdapter, ValidationError
from sqlalchemy import select
from starlette.concurrency import run_in_threadpool

from core import settings
from core.native_runtime import RuntimeFeature, run_core_rule
from core.secrets import auth_secret_key
from core.database import get_db
from core.util.encryption import decrypt_value, encrypt_value

from .models import User

_TOTP_PERIOD_SECONDS = 30
_TOTP_DIGITS = 6
_RECOVERY_CODE_COUNT = 10


class _MfaMatch(TypedDict):
    counter: int | None
    recovery_index: int | None


_MFA_MATCH = TypeAdapter(_MfaMatch)
_HASHES = TypeAdapter[list[str]](list[Annotated[str, Field(pattern=r"^[0-9a-f]{64}$")]])


class MfaNotConfiguredError(ValueError):
    """Raised when an MFA operation requires an existing setup."""


class MfaAlreadyEnabledError(ValueError):
    """Raised when setup is requested for an MFA-protected account."""


class InvalidMfaCodeError(ValueError):
    """Raised when a TOTP or recovery code is invalid or already used."""


def _normalize_recovery_code(code: str) -> str:
    return "".join(character for character in code.upper() if character.isalnum())


def _hash_recovery_codes(codes: Sequence[str]) -> list[str]:
    result = run_core_rule("user-mfa", {
        "operation": "hash_recovery",
        "key": auth_secret_key(),
        "codes": [_normalize_recovery_code(code) for code in codes],
    }, feature=RuntimeFeature.MFA_AND_ROLE_ASSIGNMENTS)
    try:
        hashes = _HASHES.validate_json(result, strict=True)
    except ValidationError:
        raise RuntimeError("The native MFA engine returned invalid recovery hashes") from None
    if len(hashes) != len(codes):
        raise RuntimeError("The native MFA engine did not hash every recovery code")
    return hashes


def _match_code(
    secret: str, code: str, *, last_counter: int | None,
    at_time: int | None = None, recovery_hashes: Sequence[str] = (),
) -> _MfaMatch:
    normalized = code.strip().replace(" ", "")
    totp = None
    if len(normalized) == _TOTP_DIGITS and normalized.isascii() and normalized.isdigit():
        padding = "=" * (-len(secret) % 8)
        totp = {
            "key_hex": base64.b32decode(f"{secret}{padding}", casefold=True).hex(),
            "code": normalized,
            "current": (at_time if at_time is not None else int(time.time())) // _TOTP_PERIOD_SECONDS,
            "last_counter": last_counter,
        }
    recovery = None
    if recovery_hashes:
        recovery = {
            "key": auth_secret_key(),
            "code": _normalize_recovery_code(code),
            "hashes": list(recovery_hashes),
        }
    if totp is None and recovery is None:
        return {"counter": None, "recovery_index": None}
    result = run_core_rule("user-mfa", {
        "operation": "verify", "totp": totp, "recovery": recovery,
    }, feature=RuntimeFeature.MFA_AND_ROLE_ASSIGNMENTS)
    try:
        return _MFA_MATCH.validate_json(result, strict=True)
    except ValidationError:
        raise RuntimeError("The native MFA engine returned an invalid result") from None


def verify_totp(
    secret: str,
    code: str,
    *,
    last_counter: int | None = None,
    at_time: int | None = None,
) -> int | None:
    """Return the accepted counter, rejecting stale and replayed TOTP values."""

    return _match_code(secret, code, last_counter=last_counter, at_time=at_time)["counter"]


async def _locked_user(user_id: int) -> User:
    user = (
        await get_db().execute(
            select(User).where(User.id == user_id).with_for_update()
        )
    ).scalar_one_or_none()
    if user is None:
        raise LookupError("User not found")
    return user


async def status(user_id: int) -> tuple[bool, bool, int]:
    user = (
        await get_db().execute(select(User).where(User.id == user_id))
    ).scalar_one_or_none()
    if user is None:
        raise LookupError("User not found")
    return (
        user.totp_enabled,
        bool(user.totp_secret_encrypted and not user.totp_enabled),
        len(user.recovery_code_hashes),
    )


async def begin_setup(user_id: int) -> tuple[str, str]:
    user = await _locked_user(user_id)
    if user.totp_enabled:
        raise MfaAlreadyEnabledError("MFA is already enabled")
    secret = base64.b32encode(secrets.token_bytes(20)).decode().rstrip("=")
    user.totp_secret_encrypted = encrypt_value(secret)
    user.totp_enabled = False
    user.totp_last_counter = None
    user.recovery_code_hashes = []
    await get_db().commit()
    label = quote(user.email, safe="")
    issuer = quote(settings.APP_NAME, safe="")
    uri = (
        f"otpauth://totp/{issuer}:{label}?secret={secret}"
        f"&issuer={issuer}&algorithm=SHA1&digits={_TOTP_DIGITS}"
        f"&period={_TOTP_PERIOD_SECONDS}"
    )
    return secret, uri


def _new_recovery_codes() -> list[str]:
    codes: list[str] = []
    for _ in range(_RECOVERY_CODE_COUNT):
        raw = secrets.token_hex(8).upper()
        codes.append(f"{raw[:4]}-{raw[4:8]}-{raw[8:12]}-{raw[12:]}")
    return codes


async def confirm_setup(user_id: int, code: str) -> list[str]:
    user = await _locked_user(user_id)
    if not user.totp_secret_encrypted:
        raise MfaNotConfiguredError("MFA setup has not been started")
    secret = decrypt_value(user.totp_secret_encrypted)
    counter = await asyncio.to_thread(verify_totp, secret, code, last_counter=user.totp_last_counter)
    if counter is None:
        raise InvalidMfaCodeError("Invalid or already used authentication code")
    recovery_codes = _new_recovery_codes()
    hashes = await asyncio.to_thread(_hash_recovery_codes, recovery_codes)
    user.totp_enabled = True
    user.totp_last_counter = counter
    user.recovery_code_hashes = hashes
    await _commit_mfa_change(user_id)
    return recovery_codes


async def verify_user_code(user: User, code: str) -> bool:
    """Verify and consume a TOTP or recovery code on a locked User row."""

    if not user.totp_enabled or not user.totp_secret_encrypted:
        return False
    secret = decrypt_value(user.totp_secret_encrypted)
    result = await asyncio.to_thread(
        _match_code, secret, code, last_counter=user.totp_last_counter,
        recovery_hashes=user.recovery_code_hashes,
    )
    counter = result["counter"]
    if counter is not None:
        user.totp_last_counter = counter
        return True

    index = result["recovery_index"]
    if index is None:
        return False
    if not 0 <= index < len(user.recovery_code_hashes):
        raise RuntimeError("The native MFA engine returned an invalid recovery index")
    user.recovery_code_hashes = [
        *user.recovery_code_hashes[:index],
        *user.recovery_code_hashes[index + 1 :],
    ]
    return True


async def disable(user_id: int, password: str, code: str) -> None:
    from .user_service import verify_password

    user = await _locked_user(user_id)
    if not await run_in_threadpool(verify_password, password, user.hashed_password):
        raise InvalidMfaCodeError("Invalid password or authentication code")
    if not await verify_user_code(user, code):
        raise InvalidMfaCodeError("Invalid password or authentication code")
    user.totp_secret_encrypted = None
    user.totp_enabled = False
    user.totp_last_counter = None
    user.recovery_code_hashes = []
    await _commit_mfa_change(user_id)


async def regenerate_recovery_codes(user_id: int, code: str) -> list[str]:
    user = await _locked_user(user_id)
    if not await verify_user_code(user, code):
        raise InvalidMfaCodeError("Invalid or already used authentication code")
    recovery_codes = _new_recovery_codes()
    user.recovery_code_hashes = await asyncio.to_thread(_hash_recovery_codes, recovery_codes)
    await _commit_mfa_change(user_id)
    return recovery_codes


async def _commit_mfa_change(user_id: int) -> None:
    """Revoke other browsers atomically, preserving the authenticated setup flow."""
    from .refresh_session_service import revoke_all_user_sessions
    from .user_service import session_family_ctx

    await get_db().flush()
    await revoke_all_user_sessions(user_id, preserve_family=session_family_ctx.get())


__all__ = [
    "InvalidMfaCodeError",
    "MfaAlreadyEnabledError",
    "MfaNotConfiguredError",
    "begin_setup",
    "confirm_setup",
    "disable",
    "regenerate_recovery_codes",
    "status",
    "verify_totp",
    "verify_user_code",
]
