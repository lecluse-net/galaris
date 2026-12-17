"""Verify ID-bound legacy access and independent refresh states on Rust."""

import asyncio
from datetime import timedelta
from functools import partial
from hashlib import sha256
import sys

import aiohttp
import socketio

from auth_fixture import cipher, connect as connect_database, sign


async def exercise(db, owner):
    base = "http://rust-cutover:8000"
    origin = "https://app.example.com"
    password = "Synthetic!LegacyAccess42"
    stored = await db.fetchval("SELECT value FROM params WHERE name='AUTH_SECRET_KEY'")
    create_access_token = partial(sign, cipher().decrypt(stored.encode()).decode())

    async with aiohttp.ClientSession(cookie_jar=aiohttp.DummyCookieJar()) as http:
        async def request(method, path, expected, *, payload=None, token=None, cookie=None, session_meta=False):
            headers = {"Authorization": f"Bearer {token}"} if token else {}
            if cookie:
                headers["Cookie"] = f"galaris_refresh={cookie}"
            if session_meta:
                headers["X-Forwarded-For"] = "192.0.2.44"
                headers["User-Agent"] = "Synthetic agent " * 40
            async with http.request(method, base + "/api/auth" + path, json=payload, headers=headers) as response:
                assert response.status == expected, (method, path, response.status, expected)
                if session_meta:
                    result = response.cookies.get("galaris_refresh")
                    return result.value if result else None
                return await response.json() if response.status in {200, 201} else None

        async def connect(token, expected):
            client = socketio.AsyncClient(reconnection=False, http_session=http)
            try:
                await client.connect(
                    base, auth={"token": token}, headers={"Origin": origin},
                    transports=["websocket"], wait_timeout=4,
                )
            except socketio.exceptions.ConnectionError:
                assert not expected, "Expected the credential reader to accept the synthetic credential"
            else:
                assert expected, "Expected the credential reader to refuse the synthetic credential"
            finally:
                await client.shutdown()

        async def new_account(email):
            return await request("POST", "/users", 201, payload={"email": email, "password": password}, token=owner)

        async def login(email):
            result = await request("POST", "/login-json", 200, payload={"email": email, "password": password})
            return result["access_token"]

        async def reject_everywhere(token):
            await request("GET", "/me", 401, token=token)
            await connect(token, False)

        original_email = "signed-legacy-original@example.com"
        original = await new_account(original_email)
        receiving = await new_account("signed-legacy-receiving@example.com")
        rotating_email = "signed-legacy-rotating@example.com"
        rotating = await new_account(rotating_email)
        rotating_access = await login(rotating_email)

        # Older signed access tickets omit version and family, not the user ID.
        original_claims = {"sub": original_email, "user_id": original["id"]}
        original_legacy = create_access_token(original_claims)
        rotating_legacy = create_access_token({"sub": rotating_email, "user_id": rotating["id"]})
        assert (await request("GET", "/me", 200, token=original_legacy))["id"] == original["id"]
        assert (await request("GET", "/me", 200, token=rotating_legacy))["id"] == rotating["id"]
        await connect(original_legacy, True)
        await connect(rotating_access, True)
        await connect(rotating_legacy, True)
        await request("GET", "/me", 401, token=create_access_token({"sub": original_email}))
        rejects = (
            create_access_token(original_claims, expires_delta=-timedelta(minutes=1)),
            create_access_token({**original_claims, "user_id": receiving["id"]}),
            create_access_token({**original_claims, "session_family": "fixture-family-never-created"}),
            create_access_token({**original_claims, "session_family": 123}),
            create_access_token({**original_claims, "auth_version": 1}),
        )
        for token in rejects:
            await reject_everywhere(token)

        await request("PUT", "/me", 200, payload={"password": "Synthetic!LegacyChanged84"}, token=rotating_access)
        await reject_everywhere(rotating_access)
        await reject_everywhere(rotating_legacy)

        renamed_email = "signed-legacy-renamed@example.com"
        await request("PUT", f"/users/{original['id']}", 200, payload={"email": renamed_email}, token=owner)
        await request("PUT", f"/users/{receiving['id']}", 200, payload={"email": original_email}, token=owner)
        receiving_access = await login(original_email)
        assert (await request("GET", "/me", 200, token=receiving_access))["id"] == receiving["id"]
        await reject_everywhere(original_legacy)
        print("Rust accepted signed ID-bound legacy access, rejected malformed or expired claims, and preserved the account boundary after rotation and address reassignment.")

        # Independent persisted refresh states use fresh browser families on a
        # dedicated account. Only fixture rows are changed, never live state.
        refresh_email = "rotation-state-fixture@example.com"
        refresh_user = await new_account(refresh_email)
        refresh_id = refresh_user["id"]

        async def family_snapshot(family):
            return await db.fetchrow(
                "SELECT count(*), count(*) FILTER (WHERE revoked_at IS NULL AND expires_at>now()) "
                "FROM user_refresh_sessions WHERE user_id=$1 AND family_id=$2", refresh_id, family,
            )

        for variant in ("unknown", "expired", "expired_revoked", "inactive", "replayed_inactive"):
            cookie = await request("POST", "/login-json", 200, payload={"email": refresh_email, "password": password}, session_meta=True)
            assert cookie
            digest = sha256(cookie.encode()).hexdigest()
            family, agent_length = await db.fetchrow(
                "SELECT family_id,length(user_agent) FROM user_refresh_sessions WHERE user_id=$1 AND token_hash=$2",
                refresh_id, digest,
            )
            assert agent_length == 512
            if variant == "replayed_inactive":
                replacement = await request("POST", "/refresh", 200, cookie=cookie, session_meta=True)
                assert replacement and replacement != cookie
            if variant in {"inactive", "replayed_inactive"}:
                await db.execute("UPDATE users SET is_active=false WHERE id=$1", refresh_id)
            elif variant in {"expired", "expired_revoked"}:
                await db.execute(
                    "UPDATE user_refresh_sessions SET expires_at=now()-interval '1 second', "
                    "revoked_at=CASE WHEN $1 THEN now() END WHERE user_id=$2 AND token_hash=$3",
                    variant == "expired_revoked", refresh_id, digest,
                )
            before, _ = await family_snapshot(family)
            denied = await request(
                "POST", "/refresh", 401,
                cookie="fixture-unknown-refresh" if variant == "unknown" else cookie, session_meta=True,
            )
            assert not denied, variant
            after, live = await family_snapshot(family)
            assert after == before and live == (1 if variant == "unknown" else 0), variant
            if variant in {"inactive", "replayed_inactive"}:
                await db.execute("UPDATE users SET is_active=true WHERE id=$1", refresh_id)
        print("Rust refused all five invalid refresh states without creating a replacement and left the live family of the unknown-cookie case unchanged.")


async def main():
    owner = sys.stdin.readline().strip()
    assert owner
    db = await connect_database()
    try:
        await exercise(db, owner)
    finally:
        await db.close()


if __name__ == "__main__":
    asyncio.run(main())
