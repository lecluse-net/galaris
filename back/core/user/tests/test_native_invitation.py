"""Redeem real platform SMTP invitations through the standalone Rust HTTP server."""

import asyncio
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from datetime import datetime, timedelta, timezone
from email import policy
from email.message import EmailMessage
from email.parser import BytesParser
from hashlib import sha256
import re
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.document import Document
from app.share import ShareConfig, ShareEffectiveAccess, ShareGrant
from core.authorize.models import Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params.runtime_settings import runtime_settings
from core.settings import settings
from core.team import TeamModel
from core.user.models import User


@asynccontextmanager
async def _mail_relay() -> AsyncIterator[tuple[int, asyncio.Queue[EmailMessage]]]:
    messages: asyncio.Queue[EmailMessage] = asyncio.Queue()

    async def smtp(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        async def send(line: bytes) -> None:
            writer.write(line + b"\r\n")
            await writer.drain()

        try:
            await send(b"220 loopback synthetic SMTP")
            while line := await reader.readline():
                parts = line.strip().split(maxsplit=1)
                command = parts[0].upper() if parts else b""
                if command in {b"EHLO", b"HELO", b"MAIL", b"RCPT", b"RSET"}:
                    await send(b"250 OK")
                elif command == b"DATA":
                    await send(b"354 End data with a dot")
                    content = bytearray()
                    while (part := await reader.readline()) not in {b"", b".\r\n"}:
                        content.extend(part[1:] if part.startswith(b"..") else part)
                    if not part:
                        return
                    message = BytesParser(policy=policy.default).parsebytes(bytes(content))
                    assert isinstance(message, EmailMessage)
                    messages.put_nowait(message)
                    await send(b"250 queued by synthetic relay")
                elif command == b"QUIT":
                    await send(b"221 bye")
                    return
                else:
                    await send(b"500 unsupported")
        finally:
            writer.close()
            await writer.wait_closed()

    async with await asyncio.start_server(smtp, "127.0.0.1", 0) as listener:
        assert listener.sockets is not None
        yield listener.sockets[0].getsockname()[1], messages


async def _link(messages: asyncio.Queue[EmailMessage], recipient: str) -> str:
    async with asyncio.timeout(5):
        message = await messages.get()
    assert message["To"] == recipient and message["From"] == "platform@example.com"
    content = message.get_content()
    assert isinstance(content, str)
    link = re.search(r"https://accounts\.example\.test/user/invitation#([A-Za-z0-9_-]{43})", content)
    assert link is not None
    return link[1]


@pytest.mark.asyncio
async def test_native_invitation_redeems_one_real_link_and_projects_access_atomically(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    app_host = "https://accounts.example.test"
    recipient = "native-invited-reader@example.com"
    admin = {"email": "native-invitation-admin@example.com", "password": "Summer-granite-sparrow-83"}
    fallback_password = "Rain through the clover meadow"
    document_content = "<p>Synthetic invitation share</p>"
    path = "/api/auth/invitations/accept"
    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", app_host)

    async with (
        _mail_relay() as (port, messages),
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url=app_host) as legacy,
        _standalone(settings.POSTGRES_DB, app_host=app_host) as native,
    ):
        for name, value in {
            "PLATFORM_SMTP_HOST": "127.0.0.1", "PLATFORM_SMTP_PORT": port,
            "PLATFORM_SMTP_FROM": "platform@example.com", "PLATFORM_SMTP_SECURITY": "none",
            "PLATFORM_SMTP_AUTHENTICATION": "none",
        }.items():
            monkeypatch.setattr(runtime_settings, name, value)
        registered = await legacy.post("/api/auth/register", json=admin)
        assert registered.status_code == 201, registered.text
        owner_id = registered.json()["id"]
        login = await legacy.post("/api/auth/login-json", json=admin)
        assert login.status_code == 200, login.text
        admin_headers = {"Authorization": f"Bearer {login.json()['access_token']}"}

        async with committed_database.begin() as writer:
            privilege = await writer.scalar(select(Privilege).where(Privilege.code == "DOCUMENT_ACCESS"))
            assert privilege is not None
            role = Role(code="invited-document-reader", privileges=[privilege])
            team = TeamModel(name="Synthetic invitation team")
            writer.add_all([role, team])
            await writer.flush()
            role_id, team_id = role.id, team.id

        invited = await legacy.post("/api/auth/users", headers=admin_headers, json={
            "email": recipient, "invite": True, "role_ids": [role_id], "default_role_id": role_id,
            "team_ids": [team_id],
        })
        assert invited.status_code == 201, invited.text
        account = invited.json()
        assert account["invitation_sent"] and account["invitation_pending"] and not account["is_active"]
        user_id = account["id"]
        expired = await _link(messages, recipient)

        async with committed_database.begin() as writer:
            pending = await writer.get(User, user_id)
            assert pending is not None
            assert pending.invitation_digest == sha256(expired.encode()).hexdigest()
            pending.invitation_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
            documents = [
                Document(title=title, owner_user_id=owner_id, provider_code="native",
                         resource_id=str(uuid4()), content=document_content,
                         content_hash=sha256(document_content.encode()).hexdigest(), size_bytes=len(document_content.encode()),
                         share=ShareConfig(id=uuid4(), resource_kind="document", global_access=global_access, group_access=0))
                for title, global_access in (("Team invite share", 0), ("Direct invite share", 0), ("Public invite share", 1))
            ]
            writer.add_all(documents)
            await writer.flush()
            team_share, direct_share, global_share = (document.share_id for document in documents)
            team_document_id = documents[0].id
            writer.add_all([
                ShareGrant(share_id=team_share, team_id=team_id, can_write=False),
                ShareGrant(share_id=direct_share, user_id=user_id, can_write=True),
            ])

        blocked = await native.post("/api/auth/login-json", json={"email": recipient, "password": fallback_password})
        assert blocked.status_code == 401

        async def redeem(
            link: str, password: str = fallback_password, confirmation: str | None = None,
            *, client: httpx.AsyncClient = native,
        ) -> httpx.Response:
            return await client.post(path, json={
                "token": link, "password": password, "password_confirmation": password if confirmation is None else confirmation,
            })

        rejected = await redeem(expired)
        expired_legacy = await redeem(expired, client=legacy)
        assert rejected.status_code == expired_legacy.status_code == 400 and rejected.json() == expired_legacy.json()
        assert expired not in rejected.text and recipient not in rejected.text
        resent = f"/api/auth/users/{user_id}/invitation"
        assert (await legacy.post(resent, headers=admin_headers)).status_code == 204
        replaced = await _link(messages, recipient)
        assert (await legacy.post(resent, headers=admin_headers)).status_code == 204
        token = await _link(messages, recipient)
        assert token != replaced and (await redeem(replaced)).json() == rejected.json()
        invalid = await redeem(token, "password-12345", confirmation="wrong confirmation")
        invalid_legacy = await redeem(token, "password-12345", confirmation="wrong confirmation", client=legacy)
        assert invalid.status_code == invalid_legacy.status_code == 422 and invalid.json() == invalid_legacy.json()
        assert "input" not in invalid.json()["detail"][0]
        assert "password-12345" not in invalid.text and token not in invalid.text
        mismatch = await redeem(token, confirmation="different confirmation")
        mismatch_legacy = await redeem(token, confirmation="different confirmation", client=legacy)
        assert mismatch.status_code == mismatch_legacy.status_code == 422 and mismatch.json() == mismatch_legacy.json()
        assert token not in mismatch.text

        async with committed_database.begin() as writer:
            await writer.execute(text("""
                CREATE FUNCTION public.qualify_refuse_invitation_projection() RETURNS trigger
                LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'synthetic projection failure'; END; $$
            """))
            await writer.execute(text("""
                CREATE TRIGGER qualify_refuse_invitation_projection BEFORE INSERT ON public.share_effective_access
                FOR EACH ROW EXECUTE FUNCTION public.qualify_refuse_invitation_projection()
            """))
        failed = await redeem(token)
        assert failed.status_code == 500 and "synthetic projection failure" not in failed.text
        async with committed_database.begin() as writer:
            pending = await writer.get(User, user_id)
            assert pending is not None and pending.invitation_pending and not pending.is_active
            assert pending.invitation_digest == sha256(token.encode()).hexdigest()
            assert (await writer.scalars(select(ShareEffectiveAccess).where(ShareEffectiveAccess.user_id == user_id))).first() is None
            await writer.execute(text("DROP TRIGGER qualify_refuse_invitation_projection ON public.share_effective_access"))
            await writer.execute(text("DROP FUNCTION public.qualify_refuse_invitation_projection()"))

        alternatives = ("Copper rooftops beside the valley", "Winter stars above the hillside")
        results = await asyncio.gather(*(redeem(token, password) for password in alternatives))
        statuses = [result.status_code for result in results]
        assert sorted(statuses) == [204, 400]
        winner = statuses.index(204)
        assert results[winner].content == b"" and "set-cookie" not in results[winner].headers
        assert (await redeem(token)).json() == rejected.json()

        async with committed_database() as reader:
            activated = await reader.get(User, user_id)
            assert activated is not None and activated.is_active and not activated.invitation_pending
            assert activated.invitation_digest is None and activated.invitation_expires_at is None
            grants = await reader.scalars(select(ShareEffectiveAccess).where(ShareEffectiveAccess.user_id == user_id))
            assert {grant.share_id: grant.can_write for grant in grants} == {
                team_share: False, direct_share: True, global_share: False,
            }

        accepted = await native.post("/api/auth/login-json", json={"email": recipient, "password": alternatives[winner]})
        assert accepted.status_code == 200, accepted.text
        member = {"Authorization": f"Bearer {accepted.json()['access_token']}"}
        privileges = await native.get("/api/authorize/my-privileges", headers=member)
        assert privileges.status_code == 200 and privileges.json() == ["DOCUMENT_ACCESS"]
        consumed = await legacy.get(f"/api/documents/{team_document_id}", headers=member)
        assert consumed.status_code == 200, consumed.text
        assert consumed.json()["item"]["title"] == "Team invite share"
        loser = await native.post("/api/auth/login-json", json={"email": recipient, "password": alternatives[1 - winner]})
        assert loser.status_code == 401
