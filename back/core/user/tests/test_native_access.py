"""Exercise native identity checks against committed, isolated PostgreSQL rows."""

import json
from datetime import datetime, timedelta, timezone
from uuid import uuid4

import jwt
import pytest
from sqlalchemy import select

from core.database import get_db_session, run_postgres_command
from core.native_runtime import RuntimeFeature, runtime_binary
from core.secrets import auth_secret_key
from core.user import auth_service, refresh_session_service, token_service
from core.user.models import User, UserRefreshSession, UserToken


@pytest.mark.asyncio
async def test_native_bearer_preserves_access_sources_and_observes_revocation(committed_database):
    binary = runtime_binary(RuntimeFeature.USER_BROWSER_SESSIONS)
    assert binary is not None, "Access qualification needs the rebuilt native runtime"

    async def authenticate(token: str, surface: str = "http") -> object:
        return json.loads(await run_postgres_command(binary, "user-authenticate", {
            "secret": auth_secret_key(), "token": token, "surface": surface,
        }))

    email = "native-access@example.test"
    async with get_db_session() as db:
        user = User(email=email, hashed_password="unused", is_active=True)
        other = User(email="native-other@example.test", hashed_password="unused", is_active=True)
        db.add_all([user, other])
        await db.flush()
        user_id, other_id = user.id, other.id
        refresh_token = await refresh_session_service.create_refresh_session(user_id)
        family = await refresh_session_service.family_for_token(refresh_token)
        personal_token, plaintext = await token_service.create_token_for_user(user_id)
        personal_id = personal_token.id

        # A family must belong to the same account, even if its ID was reused.
        db.add(UserRefreshSession(
            user_id=other_id, family_id=family, token_hash=uuid4().hex * 2,
            expires_at=datetime.now(timezone.utc) + timedelta(days=1),
        ))

    claims = {"sub": email, "user_id": user_id}
    family_jwt = auth_service.create_access_token({
        **claims, "session_family": family, "role_id": 9, "assignment_id": 12,
    })
    legacy_http = auth_service.create_access_token(claims)
    legacy_socket = auth_service.create_access_token({"sub": email})
    expected_legacy = {
        "user_id": user_id, "email": email, "method": {"kind": "browser_jwt", "session_family": None},
        "role_id": None, "assignment_id": None,
    }
    expected_family = {
        **expected_legacy, "method": {"kind": "browser_jwt", "session_family": family},
        "role_id": 9, "assignment_id": 12,
    }
    assert await authenticate(family_jwt) == expected_family
    assert await authenticate(family_jwt, "socket") == expected_family
    assert await authenticate(legacy_http) == expected_legacy
    assert await authenticate(legacy_socket) is None
    assert await authenticate(legacy_socket, "socket") == expected_legacy
    assert await authenticate(plaintext) == {**expected_legacy, "method": {"kind": "personal_token"}}

    denied = [
        {"user_id": other_id},
        {"sub": "native-other@example.test"},
        {"session_family": 123},
        {"session_family": str(uuid4())},
        {"auth_version": 1},
        {"aud": "another-application"},
        {"nbf": datetime.now(timezone.utc) + timedelta(minutes=5)},
    ]
    for override in denied:
        assert await authenticate(auth_service.create_access_token({**claims, **override})) is None
    assert await authenticate(auth_service.create_access_token(claims, -timedelta(minutes=1))) is None
    assert await authenticate(jwt.encode(claims, auth_secret_key(), algorithm="HS384")) is None
    assert await authenticate(jwt.encode(claims, "different-synthetic-signing-key-00001", algorithm="HS256")) is None

    async with get_db_session() as db:
        session = await db.scalar(select(UserRefreshSession).where(UserRefreshSession.user_id == user_id))
        assert session is not None
        session.expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    assert await authenticate(family_jwt) is None

    async with get_db_session() as db:
        session = await db.scalar(select(UserRefreshSession).where(UserRefreshSession.user_id == user_id))
        assert session is not None
        session.expires_at = datetime.now(timezone.utc) + timedelta(days=1)
        session.revoked_at = datetime.now(timezone.utc)
        personal_token = await db.get(UserToken, personal_id)
        assert personal_token is not None
        personal_token.enabled = False
    assert await authenticate(family_jwt, "socket") is None
    assert await authenticate(plaintext) is None
    assert await authenticate(legacy_http) == expected_legacy

    async with get_db_session() as db:
        user = await db.get(User, user_id)
        assert user is not None
        user.auth_version += 1
    assert await authenticate(legacy_http) is None
    assert await authenticate(legacy_socket, "socket") is None
    current = auth_service.create_access_token({**claims, "auth_version": 1})
    assert await authenticate(current) == expected_legacy

    async with get_db_session() as db:
        user = await db.get(User, user_id)
        assert user is not None
        user.is_active = False
    assert await authenticate(current) is None
