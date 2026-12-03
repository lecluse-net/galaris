"""Read exact Document browser bytes using the live Agent and Storage contracts."""

from datetime import datetime, timezone
from hashlib import sha256
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import delete, select, update

from app.agent.models import Agent, Title
from app.document.models import Document, DocumentAttachment
from app.share import ShareGrant
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.storage import StoredFile
from core.user.models import User
from core.user.user_service import encrypt_password
from tests.native_storage import native_storage_mounts as native_storage_mounts


@pytest.mark.asyncio
async def test_real_document_browser_download_checks_ranges_bytes_and_live_scope(
    committed_database, native_storage_mounts, monkeypatch,
):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    # The browser materializes top-level HTML blocks, not these raw bytes.
    inline = '\n<p>Inventaire &amp; relevé.</p>Mot nu "utile"\n'
    stamp = datetime(2026, 8, 24, 9, 0, tzinfo=timezone.utc)
    identifier = uuid4()
    password = "A synthetic maintained inventory password 653"
    async with committed_database.begin() as writer:
        privileges = list(await writer.scalars(select(Privilege).where(Privilege.code.in_(
            ["DOCUMENT_ACCESS", "DOCUMENT_EDIT"],
        ))))
        reader = User(email="native-browser-download@example.com", hashed_password=encrypt_password(password),
                      is_active=True, language="en")
        unrelated = User(email="native-browser-download-other@example.com", hashed_password=encrypt_password(password),
                         is_active=True, language="en")
        title = Title(label="Synthetic Browser download title", gender="X")
        role = Role(code="synthetic-browser-download-role", privileges=privileges)
        writer.add_all([reader, unrelated, title, role])
        await writer.flush()
        writer.add(Assignment(user_id=reader.id, role_id=role.id, is_default=True))
        selected = Agent(user_id=reader.id, title_id=title.id, code="synthetic-download-agent",
                         first_name="Synthetic", last_name="Reader", agent_driver="internal")
        unshared = Agent(user_id=reader.id, title_id=title.id, code="synthetic-download-unshared-agent",
                         first_name="Synthetic", last_name="Unshared", agent_driver="internal")
        document = Document(
            id=identifier, owner_user_id=reader.id, title="Inventaire d’été.html", provider_code="native",
            resource_id=str(identifier), content=inline, content_hash=sha256(inline.encode()).hexdigest(),
            size_bytes=len(inline.encode()), content_profile_version=1, created_at=stamp, updated_at=stamp,
        )
        writer.add_all([selected, unshared, document])
        await writer.flush()
        writer.add(ShareGrant(share_id=document.share_id, agent_id=selected.id, can_write=False))
        owner, other, share, actor, second = reader.email, unrelated.id, document.share_id, selected.id, unshared.id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        login = await native.post("/api/auth/login-json", json={"email": owner, "password": password})
        assert login.status_code == 200, login.text
        headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
        browser = "/api/file-share/browser"
        leaf = f"document://{identifier}"
        attachment_body = "Un capteur synthétique.\n".encode()
        upload = await native.post(f"/api/documents/{identifier}/attachments", headers=headers,
                                   files={"file": ("Synthetic sensor.txt", attachment_body, "text/plain")})
        assert upload.status_code == 201, upload.text
        asset = UUID(upload.json()["id"])
        attachment = f"{leaf}/attachments/{asset}"

        async def content(client, uri, *, agent=actor, preview=True, ranges=None):
            extra = {"Range": ranges} if ranges is not None else {}
            return await client.get(f"{browser}/content", headers={**headers, **extra}, params={
                "uri": uri, "agent_id": agent, "preview": str(preview).lower(), "management": "true",
            })

        oracle = await content(legacy, leaf, preview=False)
        assert oracle.status_code == 200, oracle.text
        assert oracle.content == '<p>Inventaire &amp; relevé.</p><p>Mot nu &quot;utile&quot;\n</p>'.encode()
        expected_asset = await content(legacy, attachment)
        assert expected_asset.status_code == 200 and expected_asset.content == attachment_body, expected_asset.text
        expected_range = await content(legacy, attachment, ranges="bytes=2-8")
        assert expected_range.status_code == 206 and expected_range.content == attachment_body[2:9], expected_range.text
        response = await content(native, leaf, preview=False)
        assert response.status_code == 200, (response.text, oracle.headers.get("content-type"))

        match_headers = ("content-type", "content-length", "content-disposition", "cache-control", "x-content-type-options", "accept-ranges", "content-range")

        def exact(ours, expected):
            assert ours.status_code == expected.status_code and ours.content == expected.content, (ours.text, expected.text)
            for name in match_headers:
                assert ours.headers.get(name) == expected.headers.get(name), (name, ours.headers.get(name), expected.headers.get(name))

        exact(response, oracle)
        exact(await content(native, attachment), expected_asset)
        assert expected_asset.headers["content-disposition"] == "attachment; filename*=utf-8''Synthetic%20sensor.txt"
        exact(await content(native, attachment, ranges="bytes=2-8"), expected_range)
        exact(await content(native, attachment, ranges="bytes=-7"), await content(legacy, attachment, ranges="bytes=-7"))
        for client in (legacy, native):
            missing_range = await content(client, attachment, ranges="bytes=500-900")
            assert missing_range.status_code == 416
            assert missing_range.headers["content-range"].endswith(f"*/{len(attachment_body)}")

        # Retention is authoritative in Document; the same opened bytes and
        # parent ACL apply after removal from the active listing.
        async with committed_database.begin() as writer:
            item = await writer.get(Document, identifier)
            manifest = dict(item.metadata_)
            manifest["retained_document_attachments"] = manifest.pop("document_attachments")
            item.metadata_ = manifest
            await writer.execute(update(DocumentAttachment).where(DocumentAttachment.id == asset).values(active=False))
        exact(await content(native, attachment), await content(legacy, attachment))
        assert (await content(native, attachment, agent=second)).status_code == 404
        assert (await content(native, leaf, agent=second)).status_code == 404

        # Same length is not sufficient. No response body may carry the
        # corrupted storage bytes even though registration and the ACL remain.
        async with committed_database() as reader:
            file = await reader.get(StoredFile, asset)
            path = native_storage_mounts.managed / file.storage_key
        path.write_bytes(b"!" * len(attachment_body))
        corrupted = await content(native, attachment)
        assert corrupted.status_code == 502 and corrupted.content != b"!" * len(attachment_body)
        path.write_bytes(attachment_body)
        async with committed_database.begin() as writer:
            await writer.execute(delete(ShareGrant).where(ShareGrant.share_id == share))
        assert (await content(native, attachment)).status_code == 404
        assert (await content(native, leaf)).status_code == 404
        async with committed_database.begin() as writer:
            await writer.execute(update(Agent).where(Agent.id == actor).values(user_id=other))
        assert (await content(native, attachment)).json() == {"detail": "Agent not found"}
