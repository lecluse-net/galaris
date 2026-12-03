"""Use the native creation route and inspect the same committed file and ACL."""

import asyncio
from base64 import b64encode
from hashlib import sha256

import pytest
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from sqlalchemy import select, text

from app.plugin.models import PluginEvent, PluginRelease
from app.plugin.tests.test_native_document_plugin import _FORMAT, _NUMERIC_BUILD, _release, _standalone
from core.authorize import Assignment, Privilege, Role
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password
from tests.native_storage import native_storage_mounts as native_storage_mounts


_DOCUMENTS = "/api/documents"
_PASSWORD = "Synthetic signed document fixture 37!"
_STARTER = b"NOTE\x01\xffsynthetic native starter"


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed WASM admission requires numeric packaged host build metadata")
@pytest.mark.asyncio
async def test_native_signed_document_creation_commits_the_private_starter_or_nothing(
    committed_database, native_storage_mounts, tmp_path,
):
    key = Ed25519PrivateKey.generate()
    release = _release(tmp_path / "signed-format", key, 1)
    public_key = key.public_key().public_bytes_raw().hex()
    async with committed_database.begin() as writer:
        grants = {privilege.code: privilege for privilege in await writer.scalars(
            select(Privilege).where(Privilege.code.in_(("DOCUMENT_EDIT", "DOCUMENT_ACCESS"))),
        )}
        role = Role(code="isolated-native-binary-document-create", privileges=list(grants.values()))
        owner, other = [
            User(email=f"synthetic-binary-create-{who}@example.com", display_name=who,
                 hashed_password=encrypt_password(_PASSWORD), is_active=True, language="en")
            for who in ("owner", "other")
        ]
        writer.add_all([role, owner, other, release])
        await writer.flush()
        writer.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True) for user in (owner, other)])
        release_id, owner_id, other_id = release.id, owner.id, other.id
        emails = (owner.email, other.email)

    def files():
        return {entry for entry in native_storage_mounts.managed.rglob("*") if entry.is_file()}

    async def counts():
        async with committed_database() as reader:
            return (await reader.execute(text("""
                SELECT (SELECT count(*) FROM files), (SELECT count(*) FROM file_aliases),
                       (SELECT count(*) FROM documents), (SELECT count(*) FROM document_revisions),
                       (SELECT count(*) FROM share_configs), (SELECT count(*) FROM share_effective_access),
                       (SELECT count(*) FROM memory_automation_jobs WHERE kind='document_projection')
            """))).one()

    async with _standalone(settings.POSTGRES_DB, public_key, timeout=10) as native:
        async def login(email):
            native.cookies.clear()
            opened = await native.post("/api/auth/login-json", json={"email": email, "password": _PASSWORD})
            assert opened.status_code == 200, opened.text
            return {"Authorization": f"Bearer {opened.json()['access_token']}"}

        actor, stranger = [await login(email) for email in emails]
        command = {"owner_kind": "user", "owner_id": owner_id, "title": "Synthetic signed source",
                   "document_format": _FORMAT, "folder": " Safety / Notes "}
        before, disk_before = await counts(), files()
        inactive = await native.post(_DOCUMENTS, headers=actor, json=command)
        assert inactive.status_code == 501, inactive.text
        async with committed_database.begin() as writer:
            row = await writer.get(PluginRelease, release_id)
            assert row is not None
            row.active = True
        without_receipt = await native.post(_DOCUMENTS, headers=actor, json=command)
        assert without_receipt.status_code == 501, without_receipt.text
        async with committed_database.begin() as writer:
            writer.add(PluginEvent(release_id=release_id, user_id=owner_id, operation="activated", forced=False))

        bad_owner = await native.post(_DOCUMENTS, headers=actor, json={**command, "owner_id": other_id})
        assert bad_owner.status_code == 403, bad_owner.text
        bypass = await native.post(
            _DOCUMENTS, headers={**actor, "X-Editorial-Profile-Version": "1"},
            json={**command, "payload": {"base64": "eA=="}},
        )
        assert bypass.status_code == 422, bypass.text
        assert await counts() == before and files() == disk_before

        created = await native.post(_DOCUMENTS, headers=actor, json=command)
        assert created.status_code == 201, created.text
        receipt = created.json()
        identity = receipt["id"]
        url = f"{_DOCUMENTS}/{identity}"
        digest = sha256(_STARTER).hexdigest()
        assert (receipt["document_format"], receipt["format_version"], receipt["revision"]) == (_FORMAT, 1, 1)
        assert receipt["content_hash"] == digest and receipt["size_bytes"] == len(_STARTER)
        assert receipt["metadata"] == {"document_path": "Safety/Notes"}
        assert receipt["access"] == {"can_read": True, "can_write": True}
        assert receipt["grants"] == []
        assert (await native.get(url, headers=stranger)).status_code == 403
        retained = await native.get(f"{url}/content-revisions/1", headers=actor)
        assert retained.status_code == 200, retained.text
        assert retained.json()["payload"] == {"base64": b64encode(_STARTER).decode(), "text": None}

        async with committed_database() as reader:
            stored = (await reader.execute(text("""
                SELECT d.provider_code,d.storage_kind,d.resource_id=f.id::text,d.content IS NULL,d.search_text,
                       f.sha256,f.storage_key,r.file_id=f.id,r.content_hash=f.sha256,r.document_content_version,
                       r.author_user_id,a.uri,s.global_access,s.group_access,e.user_id,e.can_write
                FROM documents d JOIN document_revisions r ON r.document_id=d.id AND r.revision=1
                JOIN files f ON f.id=d.file_id
                JOIN file_aliases a ON a.file_id=f.id
                JOIN share_configs s ON s.id=d.share_id
                JOIN share_effective_access e ON e.share_id=s.id
                WHERE d.id=CAST(:id AS uuid)
            """), {"id": identity})).one()
        assert stored[:6] == ("native", "file", True, True, "synthetic native starter", digest)
        assert stored[7:] == (True, True, True, owner_id, f"document://{identity}/content-revisions/1", 0, 0, owner_id, True)
        assert (native_storage_mounts.managed / stored.storage_key).read_bytes() == _STARTER
        saved, disk_saved = await counts(), files()
        assert saved == tuple(value + 1 for value in before)

        async with committed_database.begin() as writer:
            await writer.execute(text("""ALTER TABLE public.document_revisions
                ADD CONSTRAINT fixture_binary_starter_abort CHECK (title <> 'Synthetic revision failure') NOT VALID"""))
        failed = await native.post(_DOCUMENTS, headers=actor, json={**command, "title": "Synthetic revision failure"})
        assert failed.status_code == 500, failed.text
        assert "fixture_binary_starter_abort" not in failed.text
        assert await counts() == saved and files() == disk_saved

        # Block the existing Storage publication after format preparation. The
        # write must recheck the selected release, not consume a stale starter.
        async with asyncio.TaskGroup() as tasks:
            async with committed_database.begin() as locker, committed_database() as observer:
                await locker.execute(text("SELECT pg_advisory_xact_lock(4729182036851)"))
                blocker = await locker.scalar(text("SELECT pg_backend_pid()"))
                pending = tasks.create_task(native.post(_DOCUMENTS, headers=actor, json=command))
                async with asyncio.timeout(4):
                    while True:
                        await observer.execute(text("SELECT pg_stat_clear_snapshot()"))
                        waiting = await observer.scalar(text("""
                            SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname=current_database()
                            AND application_name='galaris-http-write' AND CAST(:pid AS integer)=ANY(pg_blocking_pids(pid)))
                        """), {"pid": blocker})
                        if waiting:
                            break
                        await asyncio.sleep(.01)
                async with committed_database.begin() as writer:
                    row = await writer.get(PluginRelease, release_id)
                    assert row is not None
                    row.active = False
                    row.revoked = True
            revoked = await pending
        assert revoked.status_code == 409, revoked.text
        assert (await native.post(_DOCUMENTS, headers=actor, json=command)).status_code == 501
        assert await counts() == saved and files() == disk_saved
        assert (native_storage_mounts.managed / stored.storage_key).read_bytes() == _STARTER
