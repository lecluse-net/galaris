"""Browse a published Document attachment as the Composer picker's managed Agent."""

from datetime import datetime, timezone
from hashlib import sha256
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import delete, select, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.document.models import Document, DocumentNesting, DocumentTag, DocumentTagAssignment
from app.share import ShareGrant
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.storage import StoredFile
from core.user.models import User
from core.user.user_service import encrypt_password
from tests.native_storage import StorageMounts, native_storage_mounts as native_storage_mounts


@pytest.mark.asyncio
async def test_managed_document_picker_uses_live_human_and_agent_authority(
    committed_database: async_sessionmaker[AsyncSession], native_storage_mounts: StorageMounts,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "A synthetic filing password 392"
    stamp = datetime(2026, 8, 24, 9, 0, tzinfo=timezone.utc)
    async with committed_database.begin() as writer:
        privileges = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(
            ["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "FILE_ACCESS"],
        )))}
        document_role = Role(code="synthetic-picker-document", privileges=[privileges["DOCUMENT_ACCESS"], privileges["DOCUMENT_EDIT"]])
        file_role = Role(code="synthetic-picker-file-only", privileges=[privileges["FILE_ACCESS"]])
        owner = User(email="native-picker-owner@example.com", hashed_password=encrypt_password(password), is_active=True, language="en")
        other = User(email="native-picker-other@example.com", hashed_password=encrypt_password(password), is_active=True, language="en")
        title = Title(label="Synthetic picker title", gender="X")
        writer.add_all([owner, other, title, document_role, file_role])
        await writer.flush()
        writer.add_all([Assignment(user_id=owner.id, role_id=document_role.id, is_default=True),
                        Assignment(user_id=other.id, role_id=file_role.id, is_default=True)])

        def actor(label: str, user: int) -> Agent:
            return Agent(user_id=user, title_id=title.id, code=f"synthetic-picker-{label}",
                         first_name="Synthetic", last_name=label, agent_driver="internal")

        agent, second, unrelated = actor("first", owner.id), actor("second", owner.id), actor("other", other.id)
        writer.add_all([agent, second, unrelated])
        await writer.flush()

        def new_document(title: str, *, owner_user: int | None = None, owner_agent: int | None = None) -> Document:
            identifier = uuid4()
            body = "<p>A synthetic archive note.</p>"
            return Document(id=identifier, owner_user_id=owner_user, owner_agent_id=owner_agent,
                            title=title, provider_code="native", resource_id=str(identifier), content=body,
                            size_bytes=len(body), content_hash=sha256(body.encode()).hexdigest(),
                            created_at=stamp, updated_at=stamp)

        visible = new_document("Blue field note", owner_user=owner.id)
        nested = new_document("Nested field note", owner_user=owner.id)
        human_only = new_document("Private filing note", owner_user=owner.id)
        agent_only = new_document("Agent filing note", owner_agent=agent.id)
        hidden = new_document("Unrelated private note", owner_user=other.id)
        folder = DocumentTag(user_id=owner.id, name="Synthetic filing cabinet")
        writer.add_all([visible, nested, human_only, agent_only, hidden, folder])
        await writer.flush()
        leaf = DocumentTag(user_id=owner.id, parent_id=folder.id, name="Synthetic filing drawer", icon="folder")
        writer.add(leaf)
        await writer.flush()
        writer.add_all([DocumentTagAssignment(tag_id=leaf.id, document_id=visible.id),
                        DocumentNesting(user_id=owner.id, document_id=nested.id, parent_document_id=visible.id),
                        ShareGrant(share_id=visible.share_id, agent_id=agent.id, can_write=False)])
        agent_id, second_id, unrelated_id, other_id = agent.id, second.id, unrelated.id, other.id
        document_id, share_id, folder_id, leaf_id = visible.id, visible.share_id, folder.id, leaf.id
        nested_id, human_only_id, agent_only_id, hidden_id = nested.id, human_only.id, agent_only.id, hidden.id
        owner_email, other_email = owner.email, other.email

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(address: str) -> dict[str, str]:
            native.cookies.clear()
            response = await native.post("/api/auth/login-json", json={"email": address, "password": password})
            assert response.status_code == 200, response.text
            return {"Authorization": f"Bearer {response.json()['access_token']}"}

        mine, file_only = [await login(address) for address in (owner_email, other_email)]
        browser = "/api/file-share/browser"
        document_uri = f"document://{document_id}"
        collection_uri = f"{document_uri}/attachments/"
        cabinet_uri = f"document://folders/{folder_id}/"
        drawer_uri = f"document://folders/{leaf_id}/"
        asset_ids = set()
        for name in ("Synthetic field notes.txt", "Synthetic inventory.txt"):
            contents = f"Published synthetic bytes for {name}.\n".encode()
            upload = await native.post(f"/api/documents/{document_id}/attachments", headers=mine,
                                       files={"file": (name, contents, "text/plain")})
            assert upload.status_code == 201, upload.text
            identity = UUID(upload.json()["id"])
            asset_ids.add(str(identity))
            async with committed_database() as reader:
                record = await reader.get(StoredFile, identity)
                assert record is not None and record.name == name and record.deleted_at is None
                assert (native_storage_mounts.managed / record.storage_key).read_bytes() == contents

        async def listing(client: httpx.AsyncClient, uri: str, status: int = 200,
                          agent: int = agent_id, headers: dict[str, str] = mine, **params: object):
            request = {"agent_id": agent, "management": "true", "uri": uri, **params}
            response = await client.get(f"{browser}/entries", headers=headers, params=request)
            assert response.status_code == status, (request, response.text)
            return response.json()

        old_schemes = await legacy.get(f"{browser}/schemes", headers=mine, params={"agent_id": agent_id})
        assert old_schemes.status_code == 200, old_schemes.text
        document_scheme = next(item for item in old_schemes.json() if item["scheme"] == "document")
        oracle_root = await listing(legacy, "document://")
        assert {entry["uri"] for entry in oracle_root["entries"]} == {cabinet_uri, f"document://{human_only_id}"}
        oracle_drawer = await listing(legacy, drawer_uri)
        assert {entry["uri"] for entry in oracle_drawer["entries"]} == {document_uri, f"document://{nested_id}"}
        oracle_files = await listing(legacy, collection_uri, limit=1)
        assert oracle_files["truncated"] and oracle_files["next_cursor"] == "1"

        new_schemes = await native.get(f"{browser}/schemes", headers=mine, params={"agent_id": agent_id})
        assert new_schemes.status_code == old_schemes.status_code, (new_schemes.text, document_scheme)
        assert new_schemes.json() == [document_scheme]
        assert (await native.get(f"{browser}/schemes", headers=mine, params={"agent_id": unrelated_id})).status_code == 404
        assert (await native.get(f"{browser}/schemes", headers=file_only, params={"agent_id": unrelated_id})).json() == []

        def without_picker_pointer(payload: dict) -> dict:
            return {**payload, "entries": [{k: v for k, v in entry.items() if k != "attachment_collection_uri"}
                                            for entry in payload["entries"]]}

        root = await listing(native, "document://")
        assert root == oracle_root
        cabinet = await listing(native, root["entries"][0]["uri"])
        assert cabinet == await listing(legacy, cabinet_uri)
        assert [row["uri"] for row in cabinet["entries"]] == [drawer_uri]
        drawer = await listing(native, cabinet["entries"][0]["uri"])
        assert without_picker_pointer(drawer) == oracle_drawer
        assert [row["uri"] for row in drawer["ancestors"]] == ["document://", cabinet_uri, drawer_uri]
        item = next(row for row in drawer["entries"] if row["uri"] == document_uri)
        assert not item["is_collection"] and item["attachment_collection_uri"] == collection_uri
        assert all("attachment_collection_uri" not in row for row in drawer["entries"] if row["uri"] != document_uri)
        attachment_collection = item["attachment_collection_uri"]
        actual_files = await listing(native, attachment_collection, limit=1)
        assert actual_files == oracle_files
        next_page = await listing(native, attachment_collection, limit=1, cursor=actual_files["next_cursor"])
        assert next_page == await listing(legacy, collection_uri, limit=1, cursor="1")
        files = [*actual_files["entries"], *next_page["entries"]]
        assert {file["entry_name"] for file in files} == asset_ids
        assert all(not file["is_collection"] and file["capabilities"] == ["copy", "info", "read"] for file in files)
        assert not next_page["truncated"] and next_page["next_cursor"] is None
        assert await listing(native, document_uri) == await listing(legacy, document_uri)

        second_view = await listing(native, drawer_uri, agent=second_id)
        assert second_view == oracle_drawer  # Still the same human entries, no Agent source pointer.
        assert await listing(native, collection_uri, status=404, agent=second_id) == {"detail": "Resource unavailable"}
        assert await listing(native, drawer_uri, status=404, agent=unrelated_id) == {"detail": "Agent not found"}
        assert await listing(native, "document://", status=403, agent=unrelated_id, headers=file_only) == await listing(
            legacy, "document://", status=403, agent=unrelated_id, headers=file_only)
        agent_root = await listing(native, "document://", management="false")
        assert agent_root == await listing(legacy, "document://", management="false")
        assert f"document://{agent_only_id}" in {entry["uri"] for entry in agent_root["entries"]}
        assert f"document://{hidden_id}" not in str([root, drawer, agent_root])

        async with committed_database.begin() as writer:
            await writer.execute(delete(ShareGrant).where(ShareGrant.share_id == share_id, ShareGrant.agent_id == agent_id))
        assert await listing(native, drawer_uri) == oracle_drawer
        assert await listing(native, attachment_collection, status=404) == await listing(legacy, collection_uri, status=404)
        async with committed_database.begin() as writer:
            await writer.execute(update(Agent).where(Agent.id == agent_id).values(user_id=other_id))
        assert (await native.get(f"{browser}/schemes", headers=mine, params={"agent_id": agent_id})).status_code == 404
        assert await listing(native, drawer_uri, status=404) == {"detail": "Agent not found"}
