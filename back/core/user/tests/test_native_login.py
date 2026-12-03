"""Exercise the standalone password login and native session lifecycle over TCP."""

import asyncio
import hmac
import time
from datetime import datetime, timedelta, timezone
from http.cookies import SimpleCookie

import jwt
import pytest
from pwdlib.hashers.bcrypt import BcryptHasher
from sqlalchemy import select

from core.authorize import Assignment, Role
from core.http.tests.test_native_http import _standalone
from core.secrets import auth_secret_key
from core.settings import settings
from core.user.models import User, UserRefreshSession
from core.util import encrypt_value
from tests.mfa_reference import totp


_PASSWORD = "synthetic-login-reference-712"
_TOTP_SECRET = "JBSWY3DPEHPK3PXP"
_RECOVERY = "7A00-CD01-CB02-EA03"


async def _seed(committed_database, email, *, mfa=False):
    recovery_hashes = []
    if mfa:
        normalized = _RECOVERY.replace("-", "").encode()
        recovery_hashes.append(hmac.digest(auth_secret_key().encode(), normalized, "sha256").hex())
    async with committed_database.begin() as writer:
        user = User(
            email=email,
            display_name="Synthetic browser account",
            hashed_password=BcryptHasher(rounds=4).hash(_PASSWORD),
            auth_version=3,
            is_active=True,
            totp_enabled=mfa,
            totp_secret_encrypted=encrypt_value(_TOTP_SECRET) if mfa else None,
            recovery_code_hashes=recovery_hashes,
        )
        writer.add(user)
        await writer.flush()
        role = await writer.scalar(select(Role).where(Role.code == "admin"))
        assert role is not None
        assignment = Assignment(user_id=user.id, role_id=role.id, is_default=True)
        writer.add(assignment)
        await writer.flush()
        return user.id, role.id, assignment.id


def _session(response, *, secure):
    assert response.status_code == 200, response.text
    name = settings.AUTH_REFRESH_COOKIE_NAME
    cookie = SimpleCookie()
    cookie.load(response.headers["Set-Cookie"])
    token = cookie[name]
    assert token["httponly"] is True
    assert token["samesite"] == "lax"
    assert token["path"] == "/api/auth"
    assert bool(token["secure"]) == secure
    assert int(token["max-age"]) == settings.AUTH_REFRESH_TOKEN_EXPIRE_DAYS * 86_400
    body = response.json()
    assert set(body) == {"access_token", "token_type"} and body["token_type"] == "bearer"
    claims = jwt.decode(body["access_token"], auth_secret_key(), algorithms=[settings.ALGORITHM])
    return token.value, body["access_token"], claims


def _cookie(token: str) -> dict[str, str]:
    return {"Cookie": f"{settings.AUTH_REFRESH_COOKIE_NAME}={token}"}


@pytest.mark.asyncio
async def test_native_mfa_login_consumes_once_and_refreshes_or_revokes_its_own_cookies(committed_database):
    email = "native-mfa-login@example.com"
    user_id, role_id, assignment_id = await _seed(committed_database, email, mfa=True)
    credentials = {"email": email, "password": _PASSWORD}
    async with _standalone(settings.POSTGRES_DB, app_host="https://native-auth.example.test") as browser:
        login = "/api/auth/login-json"
        missing_code = await browser.post(login, json=credentials)
        assert missing_code.status_code == 401
        assert missing_code.json()["detail"]["code"] == "mfa_required"
        assert missing_code.headers["WWW-Authenticate"] == "Bearer"
        assert "Set-Cookie" not in missing_code.headers
        assert (await browser.post(login, json={**credentials, "password": "synthetic-wrong-password"})).status_code == 401

        counter = int(time.time()) // 30
        code = totp(_TOTP_SECRET, counter)
        attempts = await asyncio.gather(*(browser.post(login, json={**credentials, "otp_code": code}) for _ in range(2)))
        assert sorted(response.status_code for response in attempts) == [200, 401]
        denied = next(response for response in attempts if response.status_code == 401)
        assert denied.json()["detail"]["code"] == "invalid_mfa_code"
        first, first_access, claims = _session(next(response for response in attempts if response.status_code == 200), secure=True)
        assert len(first) == 64
        assert (claims["user_id"], claims["role_id"], claims["assignment_id"]) == (user_id, role_id, assignment_id)
        assert claims["role_code"] == "admin" and claims["sub"] == email and claims["auth_version"] == 3

        async with committed_database() as reader:
            user = await reader.get(User, user_id)
            assert user is not None and user.totp_last_counter == counter
            assert user.failed_login_attempts == 1
            assert len(list(await reader.scalars(select(UserRefreshSession).where(UserRefreshSession.user_id == user_id)))) == 1

        # A form login with a Python-generated recovery hash consumes it atomically
        # and replaces the previous browser family, even when sent a predecessor.
        recovery_form = {"username": email, "password": _PASSWORD, "otp_code": _RECOVERY.lower()}
        second, second_access, second_claims = _session(await browser.post(
            "/api/auth/login", data=recovery_form, headers=_cookie(first),
        ), secure=True)
        assert second_claims["session_family"] != claims["session_family"]
        privileges = "/api/authorize/my-privileges"
        assert (await browser.get(privileges, headers={"Authorization": f"Bearer {first_access}"})).status_code == 401
        repeated = await browser.post("/api/auth/login", data=recovery_form, headers=_cookie(second))
        assert repeated.status_code == 401 and repeated.json()["detail"]["code"] == "invalid_mfa_code"
        assert "Set-Cookie" not in repeated.headers
        async with committed_database() as reader:
            user = await reader.get(User, user_id)
            assert user is not None and user.recovery_code_hashes == []

        rotated, access, rotated_claims = _session(await browser.post("/api/auth/refresh", headers=_cookie(second)), secure=True)
        assert rotated != second and rotated_claims["session_family"] == second_claims["session_family"]
        assert (await browser.get(privileges, headers={"Authorization": f"Bearer {access}"})).status_code == 200
        # Logout using the earlier cookie still revokes the most recent member.
        logged_out = await browser.post("/api/auth/logout", headers=_cookie(second))
        assert logged_out.status_code == 200 and "Max-Age=0" in logged_out.headers["Set-Cookie"]
        for token in (second_access, access):
            assert (await browser.get(privileges, headers={"Authorization": f"Bearer {token}"})).status_code == 401


@pytest.mark.asyncio
async def test_native_login_keeps_account_lockout_validation_and_per_route_rate_limits(committed_database):
    email = "postmaster@example.com"
    user_id, _, _ = await _seed(committed_database, email)
    credentials = {"email": "Synthetic Name <Postmaster@EXAMPLE.Com>", "password": _PASSWORD}
    async with _standalone(settings.POSTGRES_DB, app_host="http://native-auth.example.test") as browser:
        login = "/api/auth/login-json"
        for _ in range(settings.AUTH_LOGIN_LOCKOUT_THRESHOLD):
            response = await browser.post(login, json={**credentials, "password": "synthetic-wrong-password"})
            assert response.status_code == 401 and response.headers["WWW-Authenticate"] == "Bearer"
        locked = await browser.post(login, json=credentials)
        assert locked.status_code == 423
        assert locked.json()["detail"]["code"] == "account_locked"
        assert 1 <= int(locked.headers["Retry-After"]) <= settings.AUTH_LOGIN_LOCKOUT_BASE_SECONDS
        assert "Set-Cookie" not in locked.headers

        async with committed_database.begin() as writer:
            account = await writer.get(User, user_id)
            assert account is not None and account.failed_login_attempts == settings.AUTH_LOGIN_LOCKOUT_THRESHOLD
            assert list(await writer.scalars(select(UserRefreshSession).where(UserRefreshSession.user_id == user_id))) == []
            account.locked_until = datetime.now(timezone.utc) - timedelta(seconds=1)

        _, _, claims = _session(await browser.post(login, json=credentials), secure=False)
        assert claims["sub"] == email
        async with committed_database() as reader:
            account = await reader.get(User, user_id)
            assert account is not None and account.locked_until is None and account.failed_login_attempts == 0

        for _ in range(3):
            invalid = await browser.post(login, json={"email": email, "password": {"synthetic-private": "example"}, "otp_code": "123"})
            assert invalid.status_code == 422
            assert "synthetic-private" not in invalid.text
            assert [error["loc"] for error in invalid.json()["detail"]] == [["body", "password"], ["body", "otp_code"]]
        throttled = await browser.post(login, json=credentials)
        assert throttled.status_code == 429
        assert throttled.json() == {"error": "Rate limit exceeded: 10 per 1 minute"}

        invalid_grant = await browser.post("/api/auth/login", data={
            "username": email, "password": _PASSWORD, "grant_type": "client_credentials",
        })
        assert invalid_grant.status_code == 422
        assert invalid_grant.json()["detail"][0]["loc"] == ["body", "grant_type"]
        _session(await browser.post("/api/auth/login", files={
            "username": (None, email), "password": (None, _PASSWORD), "grant_type": (None, "password"),
        }), secure=False)
