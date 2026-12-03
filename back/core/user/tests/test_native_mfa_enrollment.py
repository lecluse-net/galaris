"""Enroll with a browser, restart, and prove the same factor protects login."""

import asyncio
import re
import time
from urllib.parse import parse_qs, quote, urlsplit
from uuid import uuid4

import httpx
import pytest
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user import UserModel
from core.user.user_service import encrypt_password
from core.util.encryption import decrypt_value
from tests.mfa_reference import totp


@pytest.mark.asyncio
async def test_native_mfa_enrollment_persists_and_only_current_browser_survives(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic MFA enrollment account password 51!"
    hashed = encrypt_password(password)
    async with committed_database.begin() as writer:
        account = UserModel(email=f"mfa+{uuid4().hex}@example.com", hashed_password=hashed,
                            is_active=True, language="en")
        outsider = UserModel(email=f"other-mfa-{uuid4().hex}@example.com", hashed_password=hashed,
                             is_active=True, language="en")
        writer.add_all([account, outsider])
        await writer.flush()
        user_id, email, other_email = account.id, account.email, outsider.email

    base = "/api/auth/mfa"
    cookie_name = settings.AUTH_REFRESH_COOKIE_NAME
    absent = {"enabled": False, "setup_pending": False, "recovery_codes_remaining": 0}

    def bearer(token: str) -> dict[str, str]:
        return {"Authorization": f"Bearer {token}"}

    async def login(client: httpx.AsyncClient, address: str, code: str | None = None):
        client.cookies.clear()
        body = {"email": address, "password": password}
        if code is not None:
            body["otp_code"] = code
        response = await client.post("/api/auth/login-json", json=body)
        client.cookies.clear()
        return response

    async def saved() -> UserModel:
        async with committed_database() as reader:
            row = await reader.get(UserModel, user_id)
            assert row is not None
            return row

    async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy:
        async def same_status(client: httpx.AsyncClient, headers: dict[str, str], expected: dict[str, bool | int]) -> None:
            current = await client.get(f"{base}/status", headers=headers)
            oracle = await legacy.get(f"{base}/status", headers=headers)
            assert current.status_code == oracle.status_code == 200
            assert current.headers.get("cache-control") == "no-store"
            assert current.json() == oracle.json() == expected

        # A first binary writes the pending secret. No secret is returned by
        # status, even to the authenticated browser that requested the setup.
        async with _standalone(settings.POSTGRES_DB) as native:
            first = await login(native, email)
            second = await login(native, email)
            other = await login(native, other_email)
            assert first.status_code == second.status_code == other.status_code == 200
            current = bearer(first.json()["access_token"])
            retired = bearer(second.json()["access_token"])
            neighbor = bearer(other.json()["access_token"])
            first_cookie = first.cookies.get(cookie_name)
            other_cookie = other.cookies.get(cookie_name)
            assert first_cookie and other_cookie
            await same_status(native, current, absent)
            await same_status(native, neighbor, absent)
            no_bearer = await native.get(f"{base}/status", headers={"Cookie": f"{cookie_name}={first_cookie}"})
            assert no_bearer.status_code == 401 and no_bearer.headers.get("www-authenticate") == "Bearer"

            minted = await native.post("/api/auth/me/tokens", headers=current, json={"label": "Synthetic MFA test token"})
            assert minted.status_code == 201
            personal = bearer(minted.json()["token"])
            for verb, route, payload in (("GET", "status", None), ("POST", "setup", None), ("POST", "confirm", {"code": "not-a-code"})):
                path = f"{base}/{route}"
                rust = await native.request(verb, path, headers=personal, json=payload)
                python = await legacy.request(verb, path, headers=personal, json=payload)
                assert rust.status_code == python.status_code == 403
                assert rust.json() == python.json()

            no_setup = await native.post(f"{base}/confirm", headers=current, json={"code": "not-a-code"})
            oracle = await legacy.post(f"{base}/confirm", headers=current, json={"code": "not-a-code"})
            assert no_setup.status_code == oracle.status_code == 400
            assert no_setup.json() == oracle.json()
            setup = await native.post(f"{base}/setup", headers={
                **current, "Cookie": f"{cookie_name}={other_cookie}", "Origin": "https://synthetic.example.test",
            })
            assert setup.status_code == 200
            assert setup.headers.get("cache-control") == "no-store" and "set-cookie" not in setup.headers
            setup_payload = setup.json()
            assert set(setup_payload) == {"secret", "provisioning_uri"}
            secret = setup_payload["secret"]
            if not re.fullmatch(r"[A-Z2-7]{32}", secret):
                pytest.fail("Unexpected TOTP secret format", pytrace=False)
            uri = urlsplit(setup_payload["provisioning_uri"])
            issuer = parse_qs(uri.query).get("issuer", [""])[0]
            assert issuer == settings.APP_NAME
            assert (uri.scheme, uri.netloc, uri.path) == ("otpauth", "totp", f"/{quote(issuer, safe='')}:{quote(email, safe='')}")
            if parse_qs(uri.query) != {"secret": [secret], "issuer": [issuer], "algorithm": ["SHA1"], "digits": ["6"], "period": ["30"]}:
                pytest.fail("Unexpected provisioning format", pytrace=False)
            pending_record = await saved()
            assert pending_record.totp_secret_encrypted and pending_record.totp_last_counter is None
            if pending_record.totp_secret_encrypted == secret or decrypt_value(pending_record.totp_secret_encrypted) != secret:
                pytest.fail("MFA secret is not sealed in the deployment credential format", pytrace=False)
            assert pending_record.recovery_code_hashes == []

        # A different process sees the pending setup and confirms the same
        # persisted ciphertext. A simultaneous replay cannot mint another set.
        async with _standalone(settings.POSTGRES_DB) as native:
            pending = {**absent, "setup_pending": True}
            await same_status(native, current, pending)
            await same_status(native, neighbor, absent)
            no_wrong = await native.post(f"{base}/confirm", headers=current, json={"code": "too-s"})
            assert no_wrong.status_code == 422 and no_wrong.json()["detail"][0]["type"] == "string_too_short"
            failed = await native.post(f"{base}/confirm", headers=current, json={"code": "not-a-code"})
            oracle = await legacy.post(f"{base}/confirm", headers=current, json={"code": "not-a-code"})
            assert failed.status_code == oracle.status_code == 400
            assert failed.json() == oracle.json()
            await same_status(native, retired, pending)

            counter = int(time.time()) // 30
            used_code = totp(secret, counter)
            confirmed = await asyncio.gather(*(
                native.post(f"{base}/confirm", headers=current, json={"code": used_code}) for _ in range(2)
            ))
            assert sorted(result.status_code for result in confirmed) == [200, 400]
            receipt = next(result for result in confirmed if result.status_code == 200)
            assert set(receipt.json()) == {"recovery_codes"}
            assert receipt.headers.get("cache-control") == "no-store" and "set-cookie" not in receipt.headers
            recovery_codes = receipt.json()["recovery_codes"]
            if len(set(recovery_codes)) != 10 or any(not re.fullmatch(r"[0-9A-F]{4}(?:-[0-9A-F]{4}){3}", code) for code in recovery_codes):
                pytest.fail("Unexpected recovery credential format", pytrace=False)
            persisted = await saved()
            assert persisted.totp_enabled and persisted.totp_last_counter == counter
            if persisted.totp_secret_encrypted != pending_record.totp_secret_encrypted:
                pytest.fail("Confirmation replaced the enrolled secret", pytrace=False)
            hashes = persisted.recovery_code_hashes
            if len(set(hashes)) != 10 or any(not re.fullmatch(r"[0-9a-f]{64}", value) for value in hashes):
                pytest.fail("Recovery credentials were not stored as digests", pytrace=False)
            assert (await native.get(f"{base}/status", headers=retired)).status_code == 401
            await same_status(native, current, {"enabled": True, "setup_pending": False, "recovery_codes_remaining": 10})
            await same_status(native, neighbor, absent)
            assert (await native.post(f"{base}/setup", headers=current)).status_code == 409

        # A fresh binary must enforce MFA, reject the enrollment counter's
        # replay, and consume a real recovery credential only once.
        async with _standalone(settings.POSTGRES_DB) as native:
            missing = await login(native, email)
            assert missing.status_code == 401 and missing.json()["detail"]["code"] == "mfa_required"
            reused = await login(native, email, used_code)
            assert reused.status_code == 401 and reused.json()["detail"]["code"] == "invalid_mfa_code"
            fresh_totp = totp(secret, max(counter + 1, int(time.time()) // 30))
            assert (await login(native, email, fresh_totp)).status_code == 200
            recovery = recovery_codes[0].lower().replace("-", " ")
            recovered = await login(native, email, recovery)
            assert recovered.status_code == 200
            replayed = await login(native, email, recovery)
            assert replayed.status_code == 401 and replayed.json()["detail"]["code"] == "invalid_mfa_code"
            await same_status(native, bearer(recovered.json()["access_token"]), {
                "enabled": True, "setup_pending": False, "recovery_codes_remaining": 9,
            })
            assert (await saved()).recovery_code_hashes == hashes[1:]
