"""Generate disposable credentials in the persisted format of the former server."""

import asyncio
import base64
from datetime import datetime, timedelta, timezone
from hashlib import pbkdf2_hmac, sha256
import hmac
import json
import os
import secrets
from uuid import uuid4

import asyncpg
import bcrypt
from cryptography.fernet import Fernet
import jwt


async def connect():
    assert os.environ["APP_ENV"] == "test"
    assert os.environ["POSTGRES_HOST"] == "postgres"
    assert os.environ["POSTGRES_DB"] == "rust_cutover"
    return await asyncpg.connect(
        host="postgres", database="rust_cutover", user="rust_test", password=os.environ["POSTGRES_PASSWORD"]
    )


def cipher() -> Fernet:
    key = pbkdf2_hmac("sha256", os.environ["ENCRYPTION_MASTER_KEY"].encode(), b"genial_encryption_salt_v1", 100_000)
    return Fernet(base64.urlsafe_b64encode(key))


def sign(key: str, claims: dict, expires_delta: timedelta = timedelta(minutes=15)) -> str:
    return jwt.encode({**claims, "exp": datetime.now(timezone.utc) + expires_delta}, key, algorithm="HS256")


async def seed(db):
    assert not await db.fetchval("SELECT EXISTS (SELECT FROM users)")
    key = secrets.token_urlsafe(48)
    encryption = cipher()
    assert await db.execute(
        "UPDATE params SET value=$1 WHERE name='AUTH_SECRET_KEY'", encryption.encrypt(key.encode()).decode()
    ) == "UPDATE 1"

    email = "cutover@example.com"
    name = "Synthetic cutover"
    avatar = uuid4()
    png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Z05sAAAAASUVORK5CYII="
    recovery = secrets.token_hex(8).upper()
    digest = hmac.new(key.encode(), recovery.encode(), sha256).hexdigest()
    secret = base64.b32encode(secrets.token_bytes(20))
    user = await db.fetchval(
        """INSERT INTO users(email,display_name,hashed_password,is_active,language,avatar,avatar_mime_type,
             avatar_key,totp_enabled,totp_secret_encrypted,recovery_code_hashes)
           VALUES ($1,$2,$3,true,'fr',$4,'image/png',$5,true,$6,$7) RETURNING id""",
        email, name, bcrypt.hashpw(b"Synthetic!Cutover78", bcrypt.gensalt()).decode(),
        base64.b64decode(png), avatar, encryption.encrypt(secret).decode(), json.dumps([digest]),
    )
    role = await db.fetchrow("SELECT id,display_name FROM roles WHERE code='admin'")
    assignment = await db.fetchval(
        "INSERT INTO assignments(user_id,role_id,is_default) VALUES ($1,$2,true) RETURNING id", user, role["id"]
    )
    await db.execute("INSERT INTO user_help_dismissals(user_id,help_key) VALUES($1,'cutover-help')", user)
    family = str(uuid4())
    cookie = secrets.token_urlsafe(48)
    await db.execute(
        """INSERT INTO user_refresh_sessions(user_id,family_id,token_hash,expires_at)
           VALUES ($1,$2,$3,now()+interval '1 day')""", user, family, sha256(cookie.encode()).hexdigest(),
    )
    access = sign(key, {
        "sub": email, "user_id": user, "display_name": name, "auth_version": 0, "session_family": family,
        "role_id": role["id"], "role_name": role["display_name"], "role_code": "admin", "assignment_id": assignment,
    })
    api = "ut_" + secrets.token_urlsafe(48)
    token_id = await db.fetchval(
        """INSERT INTO user_tokens(user_id,label,token_encrypted,token_hash,enabled)
           VALUES ($1,'Synthetic Python client',$2,$3,true) RETURNING id""",
        user, encryption.encrypt(api.encode()).decode(), sha256(api.encode()).hexdigest(),
    )
    # Only the disposable client's credentials leave the process, never the signing key.
    return [user, access, cookie, api, token_id, "-".join(recovery[i:i+4] for i in range(0, 16, 4)),
            f"/api/auth/avatars/{avatar}", png]


async def main():
    db = await connect()
    try:
        async with db.transaction():
            credentials = await seed(db)
        print(*credentials, sep="|")
    finally:
        await db.close()


if __name__ == "__main__":
    asyncio.run(main())
