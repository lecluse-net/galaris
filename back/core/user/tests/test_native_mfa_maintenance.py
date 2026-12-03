"""MFA maintenance requires a fresh proof and preserves the admitting browser."""

import asyncio
import re
import time
from uuid import uuid4

import httpx
import pytest
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user import UserModel
from core.user.user_service import encrypt_password
from tests.mfa_reference import totp


@pytest.mark.asyncio
@pytest.mark.parametrize("regeneration_factor", ["recovery", "totp"])
async def test_native_mfa_rotates_and_disables_with_current_session_and_fresh_factors(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
    regeneration_factor: str,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic MFA maintenance password 42!"
    hashed = encrypt_password(password)
    async with committed_database.begin() as writer:
        account = UserModel(email=f"mfa-maintain-{uuid4().hex}@example.com", hashed_password=hashed,
                            is_active=True, language="en")
        outsider = UserModel(email=f"mfa-control-{uuid4().hex}@example.com", hashed_password=hashed,
                             is_active=True, language="en")
        writer.add_all([account, outsider])
        await writer.flush()
        user_id, email, other_email, auth_version = account.id, account.email, outsider.email, account.auth_version

    base = "/api/auth/mfa"
    recover = f"{base}/recovery-codes"
    disable = f"{base}/disable"
    cookie_name = settings.AUTH_REFRESH_COOKIE_NAME

    async def record() -> UserModel:
        async with committed_database() as reader:
            user = await reader.get(UserModel, user_id)
            assert user is not None
            return user

    async def leave_only_last_backup() -> None:
        # Model a device with only its final backup code left without making
        # eight unrelated login requests. Keep the actual issued digest.
        async with committed_database.begin() as writer:
            user = await writer.get(UserModel, user_id)
            assert user is not None and len(user.recovery_code_hashes) == 9
            user.recovery_code_hashes = user.recovery_code_hashes[-1:]

    def bearer(token: str) -> dict[str, str]:
        return {"Authorization": f"Bearer {token}"}

    def recovery_codes(response: httpx.Response) -> list[str]:
        assert set(response.json()) == {"recovery_codes"}
        codes = response.json()["recovery_codes"]
        if len(set(codes)) != 10 or any(not re.fullmatch(r"[0-9A-F]{4}(?:-[0-9A-F]{4}){3}", code) for code in codes):
            pytest.fail("Unexpected recovery receipt", pytrace=False)
        return codes

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(address: str, proof: str | None = None):
            native.cookies.clear()
            credentials = {"email": address, "password": password}
            if proof is not None:
                credentials["otp_code"] = proof
            response = await native.post("/api/auth/login-json", json=credentials)
            native.cookies.clear()
            return response

        async def status(headers: dict[str, str], enabled: bool, backups: int) -> None:
            response = await native.get(f"{base}/status", headers=headers)
            oracle = await legacy.get(f"{base}/status", headers=headers)
            assert response.status_code == oracle.status_code == 200
            assert response.json() == oracle.json() == {
                "enabled": enabled, "setup_pending": False, "recovery_codes_remaining": backups,
            }

        async def refused(url: str, authority: dict[str, str], body: dict[str, object], expected_status: int) -> None:
            response = await native.post(url, headers=authority, json=body)
            oracle = await legacy.post(url, headers=authority, json=body)
            assert response.status_code == oracle.status_code == expected_status
            assert response.json() == oracle.json()
            assert "set-cookie" not in response.headers

        async def concurrent(url: str, authority: dict[str, str], body: dict[str, str], success: int) -> httpx.Response:
            results = await asyncio.gather(*(native.post(url, headers=authority, json=body) for _ in range(2)))
            assert sorted(result.status_code for result in results) == [success, 400]
            assert all("set-cookie" not in result.headers for result in results)
            chosen = next(result for result in results if result.status_code == success)
            assert chosen.headers.get("cache-control") == "no-store"
            return chosen

        signed = await login(email)
        other_signed = await login(other_email)
        assert signed.status_code == other_signed.status_code == 200
        primary_cookie = signed.cookies.get(cookie_name)
        assert primary_cookie is not None
        current = bearer(signed.json()["access_token"])
        other = bearer(other_signed.json()["access_token"])
        setup = await native.post(f"{base}/setup", headers=current)
        assert setup.status_code == 200
        secret = setup.json()["secret"]
        enrolled_counter = int(time.time()) // 30
        enrolled = await native.post(f"{base}/confirm", headers=current, json={"code": totp(secret, enrolled_counter)})
        assert enrolled.status_code == 200
        first_codes = recovery_codes(enrolled)
        competing = await login(email, first_codes[0])
        assert competing.status_code == 200
        other_family = bearer(competing.json()["access_token"])
        await leave_only_last_backup()
        await status(current, True, 1)

        personal_token = await native.post("/api/auth/me/tokens", headers=current, json={"label": "Synthetic MFA client"})
        assert personal_token.status_code == 201
        personal = bearer(personal_token.json()["token"])
        backup = first_codes[-1].lower().replace("-", " ")
        await refused(recover, {"Cookie": f"{cookie_name}={primary_cookie}"}, {"code": backup}, 401)
        await refused(recover, personal, {"code": backup}, 403)
        await refused(disable, personal, {"code": backup, "password": password}, 403)
        await refused(recover, other, {"code": backup}, 400)
        await refused(disable, other, {"code": backup, "password": password}, 400)
        await refused(disable, current, {"code": "five"}, 422)
        before = await record()
        await refused(disable, current, {"code": backup, "password": "Wrong synthetic password"}, 400)
        unchanged = await record()
        assert (unchanged.totp_enabled, unchanged.totp_last_counter, unchanged.recovery_code_hashes) == (
            before.totp_enabled, before.totp_last_counter, before.recovery_code_hashes,
        )
        await status(other_family, True, 1)

        next_counter = max(enrolled_counter + 1, int(time.time()) // 30)
        proof = backup if regeneration_factor == "recovery" else totp(secret, next_counter)
        rotated = await concurrent(recover, current, {"code": proof}, 200)
        replacement_codes = recovery_codes(rotated)
        if set(replacement_codes).intersection(first_codes):
            pytest.fail("A retired recovery credential was reissued", pytrace=False)
        regenerated = await record()
        assert regenerated.totp_last_counter == (enrolled_counter if regeneration_factor == "recovery" else next_counter)
        assert regenerated.totp_enabled and regenerated.auth_version == auth_version
        assert regenerated.totp_secret_encrypted == before.totp_secret_encrypted
        assert len(regenerated.recovery_code_hashes) == 10
        assert before.recovery_code_hashes[0] not in regenerated.recovery_code_hashes
        await status(current, True, 10)
        assert (await native.get(f"{base}/status", headers=other_family)).status_code == 401
        await refused(disable, current, {"code": backup, "password": password}, 400)
        await refused(recover, current, {"code": proof}, 400)
        await refused(f"{base}/confirm", current, {"code": replacement_codes[-1]}, 400)

        new_browser = await login(email, replacement_codes[0])
        assert new_browser.status_code == 200
        other_family = bearer(new_browser.json()["access_token"])
        await leave_only_last_backup()
        await status(current, True, 1)
        # Exercise the other proof type on disable, and attest that even a
        # concurrent repeat cannot commit a second credential transition.
        if regeneration_factor == "recovery":
            final_proof = totp(secret, max(enrolled_counter + 1, int(time.time()) // 30))
        else:
            final_proof = replacement_codes[-1]
        disabled = await concurrent(disable, current, {"code": final_proof, "password": password}, 204)
        assert disabled.content == b""
        terminal = await record()
        assert not terminal.totp_enabled and terminal.totp_last_counter is None
        assert terminal.totp_secret_encrypted is None and terminal.recovery_code_hashes == []
        assert terminal.auth_version == auth_version
        await status(current, False, 0)
        await status(other, False, 0)
        assert (await native.get(f"{base}/status", headers=other_family)).status_code == 401
        await refused(recover, current, {"code": replacement_codes[-1]}, 400)
        assert (await native.get("/api/auth/me", headers=personal)).status_code == 200
        assert (await login(email)).status_code == 200
