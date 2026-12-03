"""Black-box managed status qualification from outside the standalone image."""

import asyncio
import base64
import hashlib
import json
import os

import asyncpg
import bcrypt
import httpx
from cryptography.fernet import Fernet, InvalidToken

BACKEND = "http://embedded-harness-backend:8000"
MANAGER = "http://embedded-harness-probe:8485/managed"
INSTANCE = "qualification-managed-claude"
EXPECTED_REQUEST = f"GET /managed/instances/{INSTANCE}/status HTTP/1.1"
PRIVATE_DIAGNOSTIC = "synthetic-private-manager-detail"
PASSWORD = "synthetic-managed-harness-password"


async def main() -> None:
    if (os.environ["APP_ENV"], os.environ["POSTGRES_HOST"], os.environ["POSTGRES_DB"]) != (
        "test", "embedded-harness-db", "test_db",
    ):
        raise RuntimeError("The probe requires the isolated qualification database.")
    db = await asyncpg.connect(
        host="embedded-harness-db", database="test_db", user=os.environ["POSTGRES_USER"],
        password=os.environ["POSTGRES_PASSWORD"], timeout=5, command_timeout=5,
    )
    manager_key = Fernet.generate_key()
    manager = Fernet(manager_key)
    master = os.environ["ENCRYPTION_MASTER_KEY"].encode()
    # This runner supplies a synthetic passphrase, not a pre-encoded Fernet key.
    encryption = Fernet(base64.urlsafe_b64encode(
        hashlib.pbkdf2_hmac("sha256", master, b"genial_encryption_salt_v1", 100_000),
    ))
    seen: list[tuple[str, bool]] = []
    observation = {"status": "running", "instance": INSTANCE}

    async def observe(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        try:
            request, *headers = (await reader.readuntil(b"\r\n\r\n")).decode("ascii").split("\r\n")
            fields = dict((name.lower(), value.strip()) for name, value in
                          (line.split(":", 1) for line in headers if ":" in line))
            try:
                token = manager.decrypt(fields.get("x-harness-token", "").encode(), ttl=60)
                authenticated = token == b"auth" and "authorization" not in fields
            except InvalidToken:
                authenticated = False
            seen.append((request, authenticated))
            accepted = authenticated and request == EXPECTED_REQUEST
            code = "200 OK" if accepted else "403 Forbidden"
            body = json.dumps(observation if accepted else {}).encode()
            writer.write(
                f"HTTP/1.1 {code}\r\nContent-Type: application/json\r\n"
                f"Content-Length: {len(body)}\r\nConnection: close\r\n\r\n".encode() + body,
            )
            await writer.drain()
        finally:
            writer.close()

    try:
        async with db.transaction():
            assert await db.fetchval("SELECT count(*) FROM public.users") == 0
            role = await db.fetchval("INSERT INTO public.roles (code) VALUES ('qualification-managed') RETURNING id")
            assert await db.execute("""
                INSERT INTO public.role_privileges (role_id, privilege_id)
                SELECT $1, id FROM public.privileges WHERE code IN ('AGENT_ACCESS', 'AGENT_EDIT')
            """, role) == "INSERT 0 2"
            title = await db.fetchval("""
                INSERT INTO public.titles (label, gender) VALUES ('Synthetic qualification', 'F') RETURNING id
            """)
            password = bcrypt.hashpw(PASSWORD.encode(), bcrypt.gensalt()).decode()
            owner, neighbor = ("managed-owner@example.com", "managed-neighbor@example.com")
            for email in (owner, neighbor):
                user = await db.fetchval("""
                    INSERT INTO public.users (email, hashed_password, is_active, language)
                    VALUES ($1, $2, true, 'en') RETURNING id
                """, email, password)
                await db.execute("""
                    INSERT INTO public.assignments (user_id, role_id, is_default) VALUES ($1, $2, true)
                """, user, role)
                if email == owner:
                    agent = await db.fetchval("""
                        INSERT INTO public.agents
                            (user_id, title_id, first_name, last_name, code, agent_driver)
                        VALUES ($1, $2, 'Synthetic', 'Managed', $3, 'claude_agent') RETURNING id
                    """, user, title, INSTANCE)
            await db.execute("""
                INSERT INTO public.agent_harnesses (id, agent_id, provider_code, lifecycle_status, last_error)
                VALUES (gen_random_uuid(), $1, 'claude_agent', 'ready', $2)
            """, agent, PRIVATE_DIAGNOSTIC)
            await db.execute("""
                INSERT INTO public.params (name, value)
                VALUES ('HARNESS_MANAGER_URL', $1), ('HARNESS_MANAGER_SECRET', $2)
                ON CONFLICT (name) DO UPDATE SET value = EXCLUDED.value
            """, MANAGER, encryption.encrypt(manager_key).decode())

        url = f"/api/harnesses/agents/{agent}/status"
        async with (
            await asyncio.start_server(observe, "0.0.0.0", 8485),
            httpx.AsyncClient(base_url=BACKEND, trust_env=False, timeout=10) as client,
        ):
            async def login(email: str) -> dict[str, str]:
                result = await client.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
                assert result.status_code == 200, f"Native login returned {result.status_code}"
                client.cookies.clear()
                return {"Authorization": f"Bearer {result.json()['access_token']}"}

            assert (await client.get(url)).status_code == 401
            assert (await client.get(url, headers=await login(neighbor))).status_code == 403
            assert not seen
            authorized = await login(owner)
            for state, actions in (("running", ["stop"]), ("stopped", ["start"])):
                observation["status"] = state
                result = await client.get(url, headers=authorized)
                assert result.status_code == 200, f"Native status returned {result.status_code}"
                value = result.json()
                assert value["status"] == state and value["available_actions"] == actions
                assert value["managed"] is True and value["lifecycle_status"] == "ready"
                assert value["last_error"] == "The external Harness reported an error"
                assert PRIVATE_DIAGNOSTIC not in result.text and MANAGER not in result.text
            observation["instance"] = "qualification-unrelated"
            rejected = await client.get(url, headers=authorized)
            assert rejected.status_code == 503
            assert rejected.json() == {"detail": "The Harness manager is unavailable"}
            await db.execute("DELETE FROM public.role_privileges WHERE role_id = $1", role)
            assert (await client.get(url, headers=authorized)).status_code == 403
            assert seen == [(EXPECTED_REQUEST, True)] * 3
            assert await db.fetchval("""
                SELECT lifecycle_status FROM public.agent_harnesses WHERE agent_id = $1
            """, agent) == "ready"
    finally:
        await db.close()
    print(json.dumps({"qualification": "native-managed-status", "authenticated_manager_reads": 3,
                      "full_embedded_harness_qualification": False, "result": "pass"}))


if __name__ == "__main__":
    asyncio.run(main())
