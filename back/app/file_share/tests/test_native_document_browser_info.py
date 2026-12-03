"""Reopen canonical Document links through the real File Share browser guard."""

from datetime import datetime, timezone
from hashlib import sha256
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.document.models import Document, DocumentAttachment, DocumentTag, DocumentTagAssignment
from app.share import ShareGrant
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password
from tests.native_storage import native_storage_mounts as native_storage_mounts


@pytest.mark.asyncio
@pytest.mark.usefixtures("native_storage_mounts")
async def test_reopening_document_browser_links_rechecks_metadata_and_scope(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    document_body = "<p>Synthetic evening inventory.</p>"
    digest = sha256(document_body.encode()).hexdigest()
    password = "A synthetic Document pointer password 382"
    stamp = datetime(2026, 8, 24, 9, 0, tzinfo=timezone.utc)
    first, second = uuid4(), uuid4()
    async with committed_database.begin() as writer:
        privileges = list(await writer.scalars(select(Privilege).where(Privilege.code.in_(
            ["DOCUMENT_ACCESS", "DOCUMENT_EDIT"],
        ))))
        reader = User(email="native-browser-info@example.com", hashed_password=encrypt_password(password), is_active=True, language="en")
        outsider = User(email="native-browser-info-other@example.com", hashed_password=encrypt_password(password),
                        is_active=True, language="en")
        title = Title(label="Synthetic Browser title", gender="X")
        role = Role(code="synthetic-browser-info-role", privileges=privileges)
        writer.add_all([reader, outsider, title, role])
        await writer.flush()
        writer.add(Assignment(user_id=reader.id, role_id=role.id, is_default=True))

        def actor(code: str, user: int) -> Agent:
            return Agent(user_id=user, title_id=title.id, code=f"synthetic-browser-info-{code}",
                         first_name="Synthetic", last_name=code, agent_driver="internal")

        chosen, unshared, unmanaged = actor("first", reader.id), actor("second", reader.id), actor("third", outsider.id)
        writer.add_all([chosen, unshared, unmanaged])
        await writer.flush()
        assigned = Document(
            id=first, owner_user_id=reader.id, title="Synthetic inventory", provider_code="native", resource_id=str(first),
            content=document_body, content_hash=digest, size_bytes=len(document_body), metadata_={"document_path": "Archive/Evening"},
            content_profile_version=1, created_at=stamp, updated_at=stamp,
        )
        goal_owned = Document(
            id=second, owner_user_id=reader.id, title="Synthetic Goal tracking", provider_code="native", resource_id=str(second),
            content=document_body, content_hash=digest, size_bytes=len(document_body),
            metadata_={"goal_document_kind": "tracking"}, created_at=stamp, updated_at=stamp,
        )
        folder = DocumentTag(user_id=reader.id, name="Synthetic inventory folder", icon="folder")
        writer.add_all([assigned, goal_owned, folder])
        await writer.flush()
        writer.add_all([DocumentTagAssignment(tag_id=folder.id, document_id=assigned.id),
                        ShareGrant(share_id=assigned.share_id, agent_id=chosen.id, can_write=False),
                        ShareGrant(share_id=goal_owned.share_id, agent_id=chosen.id, can_write=True)])
        email, chosen_id, unshared_id, unmanaged_id = reader.email, chosen.id, unshared.id, unmanaged.id
        folder_id, share_id = folder.id, assigned.share_id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        login = await native.post("/api/auth/login-json", json={"email": email, "password": password})
        assert login.status_code == 200, login.text
        headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
        root = "/api/file-share/browser"
        doc, goal, directory = f"document://{first}", f"document://{second}", f"document://folders/{folder_id}/"
        collection = f"{doc}/attachments/"
        name, raw = "Synthetic evening.txt", b"Synthetic attachment bytes.\n"
        stored = await native.post(f"/api/documents/{first}/attachments", headers=headers,
                                   files={"file": (name, raw, "text/plain")})
        assert stored.status_code == 201, stored.text
        attachment = stored.json()["id"]
        uri = f"{collection}{attachment}"

        async def info(client: httpx.AsyncClient, uri: str, agent: int = chosen_id, **params: object):
            return await client.get(f"{root}/info", headers=headers, params={"uri": uri, "agent_id": agent, **params})

        oracle = await info(legacy, doc)
        assert oracle.status_code == 200 and oracle.json()["uri"] == doc, oracle.text
        assert oracle.json()["metadata"]["folder"] == "Archive/Evening"
        oracle_attachment = await info(legacy, uri)
        assert oracle_attachment.status_code == 200 and oracle_attachment.json()["name"] == name, oracle_attachment.text
        actual = await info(native, doc)
        assert actual.status_code == 200, (actual.text, oracle.text)
        assert actual.json() == oracle.json()

        async def same(uri: str, status: int = 200, agent: int = chosen_id, **params: object) -> dict:
            expected = await info(legacy, uri, agent, **params)
            actual = await info(native, uri, agent, **params)
            assert expected.status_code == status, (uri, expected.text)
            assert actual.status_code == expected.status_code and actual.json() == expected.json(), (uri, actual.text, expected.text)
            return actual.json()

        assert await same(uri) == oracle_attachment.json()
        legacy_collection = await info(legacy, collection)
        native_collection = await info(native, collection)
        assert legacy_collection.status_code == native_collection.status_code == 200
        assert native_collection.json()["capabilities"] == ["info", "list", "search"]
        assert (await same(directory))["metadata"]["icon"] == "folder"
        assert (await same("document://folders/"))["label_code"] == "collection_document_folders"
        assert await same("document://", 422)
        assert (await same(goal))["capabilities"] == ["append", "copy", "edit", "info", "read", "search", "write"]
        assert await same(f"{goal}/attachments/{attachment}", 404)  # Existing file registered to a different parent.
        await same(doc, 404, unshared_id, management="true")
        await same(uri, 404, unshared_id, management="true")
        await same(directory, 404, unshared_id)
        assert (await same(directory, 200, unshared_id, management="true"))["uri"] == directory
        await same(uri, 404, unmanaged_id)

        # A retained asset leaves the live folder but still opens by exact URI.
        async with committed_database.begin() as writer:
            item = await writer.get(Document, first)
            assert item is not None
            manifest = dict(item.metadata_)
            manifest["retained_document_attachments"] = manifest.pop("document_attachments")
            item.metadata_ = manifest
            await writer.execute(update(DocumentAttachment).where(DocumentAttachment.document_id == first).values(active=False))
        assert await same(uri) == oracle_attachment.json()
        params = {"uri": collection, "agent_id": chosen_id}
        native_listing = await native.get(f"{root}/entries", headers=headers, params=params)
        assert native_listing.status_code == 200 and native_listing.json()["entries"] == [], native_listing.text
        downloaded = await native.get(f"/api/documents/{first}/attachments/{attachment}", headers=headers,
                                      params={"agent_id": chosen_id, "preview": "false"})
        assert downloaded.status_code == 200 and downloaded.content == raw, downloaded.text

        async with committed_database.begin() as writer:
            await writer.execute(update(Document).where(Document.id == first).values(content_hash="0" * 64))
        await same(doc, 409)
        await same(uri, 409)
        async with committed_database.begin() as writer:
            await writer.execute(update(Document).where(Document.id == first).values(content_hash=digest))
            await writer.execute(delete(ShareGrant).where(ShareGrant.share_id == share_id))
        await same(doc, 404, management="true")
        await same(uri, 404, management="true")
        async with committed_database.begin() as writer:
            writer.add(ShareGrant(share_id=share_id, agent_id=chosen_id, can_write=False))
            await writer.execute(update(Document).where(Document.id == first).values(deleted_at=stamp))
        await same(doc, 404)
        await same(uri, 404)
        # Compare the complete collection descriptor captured before retention.
        # This presentation check must not hide failures of the subsequent ACLs.
        assert native_collection.json() == legacy_collection.json()
