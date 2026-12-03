"""Use the native frontend's binary PATCH contract against real storage."""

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


_PASSWORD = "Synthetic binary revision fixture 47!"
_STARTER = b"NOTE\x01\xffsynthetic native starter"
_SAVED = b"NOTE\x01\xffsynthetic binary edit"


def _edit(content: bytes, revision: int, **fields: object) -> dict[str, object]:
    return {"expected_revision": revision, "payload": {"base64": b64encode(content).decode()}, **fields}


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed WASM admission requires numeric packaged host build metadata")
@pytest.mark.asyncio
async def test_native_signed_document_save_retains_each_version_and_refuses_stale_editors(
    committed_database, native_storage_mounts, tmp_path,
):
    key = Ed25519PrivateKey.generate()
    release = _release(tmp_path / "signed-format", key, 1)
    release.active = True
    async with committed_database.begin() as writer:
        privileges = list(await writer.scalars(select(Privilege).where(
            Privilege.code.in_(("DOCUMENT_EDIT", "DOCUMENT_ACCESS")),
        )))
        role = Role(code="isolated-native-binary-document-edit", privileges=privileges)
        owner, other = [
            User(email=f"synthetic-binary-edit-{who}@example.com", display_name=who,
                 hashed_password=encrypt_password(_PASSWORD), is_active=True, language="en")
            for who in ("owner", "other")
        ]
        writer.add_all([role, owner, other, release])
        await writer.flush()
        writer.add_all(Assignment(user_id=user.id, role_id=role.id, is_default=True) for user in (owner, other))
        writer.add(PluginEvent(release_id=release.id, user_id=owner.id, operation="activated", forced=False))
        release_id, owner_id = release.id, owner.id
        emails = (owner.email, other.email)

    def files():
        return {entry for entry in native_storage_mounts.managed.rglob("*") if entry.is_file()}

    async def versions(identity: str):
        async with committed_database() as reader:
            return (await reader.execute(text("""
                SELECT r.revision,r.content_hash,f.storage_key,r.author_user_id,a.uri
                FROM document_revisions r
                JOIN files f ON f.id=r.file_id
                JOIN file_aliases a ON a.file_id=f.id
                WHERE r.document_id=CAST(:id AS uuid) ORDER BY r.revision
            """), {"id": identity})).all()

    async def counts():
        async with committed_database() as reader:
            return (await reader.execute(text("""
                SELECT (SELECT count(*) FROM files), (SELECT count(*) FROM file_aliases),
                       (SELECT count(*) FROM document_revisions), (SELECT count(*) FROM share_configs),
                       (SELECT count(*) FROM share_effective_access),
                       (SELECT count(*) FROM memory_automation_jobs WHERE kind='document_projection')
            """))).one()

    public_key = key.public_key().public_bytes_raw().hex()
    async with _standalone(settings.POSTGRES_DB, public_key, timeout=10) as native:
        async def login(email):
            native.cookies.clear()
            opened = await native.post("/api/auth/login-json", json={"email": email, "password": _PASSWORD})
            assert opened.status_code == 200, opened.text
            return {
                "Authorization": f"Bearer {opened.json()['access_token']}",
                "X-Editorial-Profile-Version": "1",
            }

        actor, stranger = [await login(email) for email in emails]
        command = {"owner_kind": "user", "owner_id": owner_id, "title": "Synthetic binary editor",
                   "document_format": _FORMAT}
        created = await native.post("/api/documents", headers=actor, json=command)
        assert created.status_code == 201, created.text
        identity = created.json()["id"]
        url = f"/api/documents/{identity}"
        baseline, disk_base = await counts(), files()

        # This is the actual DocumentContentSource.save body, not the separate
        # Text autosave envelope. It intentionally carries only a revision.
        saved = await native.patch(url, headers=actor, json=_edit(_SAVED, 1))
        assert saved.status_code == 200, saved.text
        assert saved.json()["revision"] == 2 and saved.json()["media_type"] == "application/x-native-note"
        assert saved.json()["content_hash"] == sha256(_SAVED).hexdigest()
        assert tuple(await counts()) == tuple(value + step for value, step in zip(baseline, (1, 1, 1, 0, 0, 1)))
        stable, disk_saved = await counts(), files()
        assert len(disk_saved - disk_base) == 1

        no_change = await native.patch(url, headers=actor, json=_edit(_SAVED, 2))
        assert no_change.status_code == 200 and no_change.json() == saved.json(), no_change.text
        bad_bytes = await native.patch(url, headers=actor, json=_edit(b"not a signed codec note", 2))
        assert bad_bytes.status_code == 422, bad_bytes.text
        bad_media = await native.patch(url, headers=actor, json=_edit(_STARTER, 2, media_type="text/html"))
        assert bad_media.status_code == 409, bad_media.text
        denied = await native.patch(url, headers=stranger, json=_edit(_STARTER, 2))
        assert denied.status_code == 403, denied.text
        stale = await native.patch(url, headers=actor, json=_edit(_STARTER, 1))
        assert stale.status_code == 409, stale.text
        assert await counts() == stable and files() == disk_saved

        async with committed_database.begin() as writer:
            await writer.execute(text("""ALTER TABLE public.document_revisions
                ADD CONSTRAINT fixture_binary_edit_abort CHECK (revision <> 3) NOT VALID"""))
        failed = await native.patch(url, headers=actor, json=_edit(_STARTER, 2))
        assert failed.status_code == 500, failed.text
        assert "fixture_binary_edit_abort" not in failed.text
        assert await counts() == stable and files() == disk_saved
        current = await native.get(url, headers=actor)
        assert current.status_code == 200 and current.json()["item"]["revision"] == 2, current.text

        async with committed_database.begin() as writer:
            await writer.execute(text("ALTER TABLE public.document_revisions DROP CONSTRAINT fixture_binary_edit_abort"))
        candidates = [b"NOTE\x01\xffclaim one", b"NOTE\x01\xffclaim two"]
        competing = await asyncio.gather(*(native.patch(url, headers=actor, json=_edit(value, 2)) for value in candidates))
        assert sorted(response.status_code for response in competing) == [200, 409]
        winner = next(value for value, response in zip(candidates, competing) if response.status_code == 200)
        immutable = await versions(identity)
        assert len(immutable) == 3
        for revision, (snapshot, original) in enumerate(zip(immutable, (_STARTER, _SAVED, winner)), 1):
            assert snapshot.revision == revision and snapshot.author_user_id == owner_id
            assert snapshot.uri == f"document://{identity}/content-revisions/{revision}"
            assert snapshot.content_hash == sha256(original).hexdigest()
            assert (native_storage_mounts.managed / snapshot.storage_key).read_bytes() == original
        persisted, disk_persisted = await counts(), files()
        assert len(disk_persisted - disk_saved) == 1

        # Revocation must also win after validation, while this request waits
        # to publish its file. Preflight approval alone is not write authority.
        async with asyncio.TaskGroup() as tasks:
            async with committed_database.begin() as locker, committed_database() as observer:
                await locker.execute(text("SELECT pg_advisory_xact_lock(4729182036851)"))
                blocker = await locker.scalar(text("SELECT pg_backend_pid()"))
                pending = tasks.create_task(native.patch(url, headers=actor, json=_edit(_STARTER, 3)))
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
        assert (await native.patch(url, headers=actor, json=_edit(_STARTER, 3))).status_code == 409
        assert await counts() == persisted and files() == disk_persisted
        retained = await native.get(f"{url}/content-revisions/1", headers=actor)
        assert retained.status_code == 200, retained.text
        assert retained.json()["payload"]["base64"] == b64encode(_STARTER).decode()
