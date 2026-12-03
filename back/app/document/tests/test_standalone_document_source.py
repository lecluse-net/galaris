"""The signed editor's source request is a raw, live-authorized recovery read."""

from uuid import UUID

import httpx
import pytest
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from sqlalchemy import select

from app.agent import Agent, Title
from app.document import Document
from app.document.content import bind_binary_content, prepare_binary_content
from app.document.resource_service import revision_for
from app.plugin.models import PluginEvent
from app.plugin.tests.test_native_document_plugin import _FORMAT, _NUMERIC_BUILD, _release, _standalone
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session, middleware as database_middleware
from core.settings import settings
from core.storage import StoredFile
from core.user.models import User
from core.user.user_service import encrypt_password
from tests.native_storage import native_storage_mounts as native_storage_mounts


API = "/api/documents"
PASSWORD = "Synthetic signed source fixture 79!"
ORIGINAL = b"NOTE\x01\xffsynthetic native starter"
CURRENT = b"NOTE\x01\xffsynthetic distinct current bytes"
ORIGINAL_MIME = "application/x-native-note"
CURRENT_MIME = "application/x-synthetic-next-note"


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed WASM admission requires numeric packaged host build metadata")
@pytest.mark.asyncio
async def test_native_signed_document_source_preserves_exact_bytes_after_plugin_withdrawal(
    committed_database, native_storage_mounts, monkeypatch, tmp_path,
):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    key = Ed25519PrivateKey.generate()
    release = _release(tmp_path / "signed-source", key, 1)
    release.active = True
    async with committed_database.begin() as writer:
        privileges = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(
            ["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "PLUGIN_EDIT"],
        )))}
        manage = Role(code="synthetic-source-release-editor", privileges=list(privileges.values()))
        read = Role(code="synthetic-source-reader", privileges=[privileges["DOCUMENT_ACCESS"]])
        owner, manager = [User(email=f"synthetic-source-{who}@example.com", display_name=who,
                              is_active=True, language="en", hashed_password=encrypt_password(PASSWORD))
                          for who in ("owner", "manager")]
        title = Title(label="Synthetic source reader", gender="X")
        writer.add_all([manage, read, owner, manager, title, release])
        await writer.flush()
        agent = Agent(user_id=manager.id, title_id=title.id, code="synthetic-exact-source-reader",
                      first_name="Synthetic", last_name="Source", agent_driver="internal")
        writer.add_all([agent, Assignment(user_id=owner.id, role_id=manage.id, is_default=True),
                        Assignment(user_id=manager.id, role_id=read.id, is_default=True),
                        PluginEvent(release_id=release.id, user_id=owner.id, operation="activated", forced=False)])
        await writer.flush()
        owner_id, agent_id = owner.id, agent.id
        emails = (owner.email, manager.email)

    async with (
        _standalone(settings.POSTGRES_DB, key.public_key().public_bytes_raw().hex(), timeout=10) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def token(email):
            native.cookies.clear()
            result = await native.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
            assert result.status_code == 200, result.text
            return {"Authorization": f"Bearer {result.json()['access_token']}"}

        owner, manager = [await token(email) for email in emails]
        created = await native.post(API, headers=owner, json={
            "owner_kind": "user", "owner_id": owner_id, "title": "Synthetic signed source",
            "document_format": _FORMAT,
        })
        assert created.status_code == 201, created.text
        identity = UUID(created.json()["id"])
        assert (created.json()["document_format"], created.json()["format_version"], created.json()["revision"]) == (_FORMAT, 1, 1)
        source = f"{API}/{identity}/source"

        async def compare(expected, mime, *, headers=owner, **params):
            oracle = await legacy.get(source, headers=headers, params=params)
            assert oracle.status_code == 200, oracle.text
            result = await native.get(source, headers=headers, params=params)
            assert result.status_code == 200, result.text
            assert result.content == oracle.content == expected
            assert result.headers["content-type"] == oracle.headers["content-type"] == mime
            assert result.headers["content-disposition"] == oracle.headers["content-disposition"] == 'attachment; filename="document-source"'
            assert result.headers["cache-control"] == "private, no-store"

        await compare(ORIGINAL, ORIGINAL_MIME, revision=1)
        assert (await native.get(source)).status_code == 401
        assert (await native.get(source, headers=manager, params={"revision": 99})).status_code == 403
        assert (await native.get(source, headers=owner, params={"revision": 0})).status_code == 422
        assert (await native.get(source, headers=manager, params={"export_format": "synthetic"})).status_code == 403
        assert (await native.get(source, headers=owner, params={"export_format": "synthetic"})).status_code == 501

        # Preserve a historical non-checkpoint row too. Build a distinct live
        # source using the canonical immutable file owner, not native save.
        async with get_db_session() as writer:
            doc = await writer.get(Document, identity)
            assert doc is not None
            historical = revision_for(doc, author_agent_id=None, author_user_id=owner_id, document_content_version=False)
            historical.revision = 2
            writer.add(historical)
            latest = await prepare_binary_content(CURRENT, name="synthetic-next-note.bin", media_type=CURRENT_MIME,
                                                  document_id=identity, revision=3)
            doc.revision = 3
            doc.format_version = 2
            await bind_binary_content(doc, latest)
            stored = await writer.get(StoredFile, latest)
            assert stored is not None
            stored_path = native_storage_mounts.managed / stored.storage_key
            await writer.commit()
        await compare(CURRENT, CURRENT_MIME)
        await compare(CURRENT, CURRENT_MIME, revision=3)
        await compare(ORIGINAL, ORIGINAL_MIME, revision=1)
        await compare(ORIGINAL, ORIGINAL_MIME, revision=2)
        for server in (native, legacy):
            assert (await server.get(source, headers=owner, params={"revision": 4})).status_code == 404
            assert (await server.get(source, headers=owner, params={"agent_id": agent_id})).status_code == 404

        sharing = f"{API}/{identity}/sharing"
        policy = await native.get(sharing, headers=owner)
        assert policy.status_code == 200, policy.text
        shared = await native.put(f"{sharing}-level", headers=owner, json={
            "level": "private", "expected_lock_version": policy.json()["lock_version"],
            "grants": [{"kind": "agent", "id": agent_id, "can_write": False}],
        })
        assert shared.status_code == 200, shared.text
        await compare(ORIGINAL, ORIGINAL_MIME, headers=manager, agent_id=agent_id, revision=1)
        for server in (native, legacy):
            # There is no implicit fallback from this human to their agent.
            assert (await server.get(source, headers=manager)).status_code == 403

        asset = f"/api/plugins/assets/{release.digest}/{_FORMAT}.mjs"
        assert (await native.get(asset)).status_code == 200
        for operation in ("deactivate", "remove"):
            withdrawn = await native.post(f"/api/plugins/{release.code}/{release.version}/{operation}",
                headers=owner, json={"host_identity": "0" * 64})
            assert withdrawn.status_code == 200, withdrawn.text
            assert not withdrawn.json()["active"]
        assert (await native.get(asset)).status_code == 404
        await compare(CURRENT, CURRENT_MIME, revision=3)
        await compare(ORIGINAL, ORIGINAL_MIME, headers=manager, agent_id=agent_id, revision=1)
        revoked = await native.put(f"{sharing}-level", headers=owner, json={
            "level": "private", "expected_lock_version": shared.json()["lock_version"], "grants": [],
        })
        assert revoked.status_code == 200, revoked.text
        for server in (native, legacy):
            assert (await server.get(source, headers=manager, params={"agent_id": agent_id, "revision": 1})).status_code == 403

        # The current file is validated against its registry, not merely its
        # pathname, and never substituted for retained bytes.
        stored_path.write_bytes(CURRENT[:-1] + b"!")
        changed = await native.get(source, headers=owner, params={"revision": 3})
        assert changed.status_code == 409 and CURRENT not in changed.content
        await compare(ORIGINAL, ORIGINAL_MIME, revision=1)
