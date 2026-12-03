"""Exercise signed Document admission and effective selection on standalone Rust."""

import asyncio
from collections.abc import AsyncIterator, Mapping
from contextlib import asynccontextmanager
from datetime import datetime, timedelta, timezone
from hashlib import sha256
from io import BytesIO
import json
import os
from pathlib import Path
import re
from uuid import uuid4
from zipfile import ZipFile

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
import httpx
import pytest
from sqlalchemy import delete, select, text

from app.document.models import Document, DocumentRevision
from app.plugin.bundles import MAX_UPLOAD_BYTES
from app.plugin.contracts import PluginDetail, Release
from app.plugin.models import PluginEvent, PluginRelease
from core.authorize.models import Assignment, Privilege, Role, RolePrivilege
from core.database import middleware as database_middleware
from core.settings import settings
from core.storage import DiskFileDriver, StoredFile, file_key
from core.user.models import User
from core.user.user_service import encrypt_password
from plugins.sample.package import build
from tests.native_storage import native_storage_mounts as native_storage_mounts

_FORMAT = "native.codec"
_CATALOGUE = "/api/documents/formats"
_LISTENING = b"Native HTTP listening on "
_NUMERIC_BUILD = re.fullmatch(r"(?:0|[1-9][0-9]{0,8})(?:\.(?:0|[1-9][0-9]{0,8})){2}", settings.APP_VERSION)


async def _signed_catalogue(client: httpx.AsyncClient, headers: dict[str, str]) -> list[dict]:
    response = await client.get(_CATALOGUE, headers=headers)
    assert response.status_code == 200, response.text
    # The built-in editor is independent of every release and signer, and
    # cannot prove that a digest is effective.
    builtin, *plugins = response.json()
    assert (builtin["code"], builtin["version"], builtin["provider"]) == ("text", 1, "galaris")
    assert "plugin_editor" not in builtin
    return plugins


@asynccontextmanager
async def _standalone(
    database: str, public_key: str, *, approved: bool = True, environment: Mapping[str, str] | None = None,
    timeout: float = 5,
) -> AsyncIterator[httpx.AsyncClient]:
    assert settings.APP_ENV == "test" and database.startswith("test_concurrency_")
    server = await asyncio.create_subprocess_exec(
        "/usr/local/bin/galaris-runtime", "serve-native-http", "127.0.0.1:0",
        env={**os.environ, **(environment or {}), "PATH": "/nonexistent", "POSTGRES_DB": database,
             "PLUGIN_TRUSTED_PUBLISHERS": json.dumps({"native": public_key}),
             "PLUGIN_EXECUTABLE_PUBLISHERS": '["native"]' if approved else "[]"},
        stderr=asyncio.subprocess.PIPE,
    )
    try:
        assert server.stderr is not None
        startup = []
        async with asyncio.timeout(8):
            while listening := await server.stderr.readline():
                if listening.startswith(_LISTENING):
                    break
                startup.append(listening)
        assert listening.startswith(_LISTENING), b"".join(startup).decode(errors="replace").strip()
        address = listening[len(_LISTENING):].strip().decode("ascii")
        async with httpx.AsyncClient(base_url=f"http://{address}", timeout=timeout, trust_env=False) as client:
            yield client
    finally:
        if server.returncode is None:
            server.terminate()
        try:
            async with asyncio.timeout(8):
                assert await server.wait() == 0
        finally:
            if server.returncode is None:
                server.kill()
                await server.wait()


def _release(
    source: Path, key: Ed25519PrivateKey, version: int, *, valid_starter: bool = True, editor: bool = True,
    code: str = _FORMAT,
) -> PluginRelease:
    (source / "backend").mkdir(parents=True, exist_ok=True)
    (source / "frontend").mkdir(exist_ok=True)
    (source / f"backend/{code}.wasm").write_bytes(Path("/opt/galaris/samples/document-note.wasm").read_bytes())
    starter = b"NOTE\x01\xffsynthetic native starter" if valid_starter else b"unsupported native starter"
    (source / f"backend/{code}.bin").write_bytes(starter)
    (source / f"frontend/{code}.mjs").write_text(
        f"export function createFormat() {{ return {{ version: {version} }}; }}" if editor
        else "export const validModuleButNotAnEditor = true;",
    )
    labels = {"en": "Native test codec", "fr": "Codec natif de test"}
    host_major = int(settings.APP_VERSION.split(".")[0])
    (source / "manifest.json").write_text(json.dumps({
        "format_version": 3, "code": code, "version": f"{version}.0.0",
        "label": labels, "description": labels,
        "minimum_galaris_version": "0.0.0",
        "maximum_galaris_version_exclusive": f"{host_major + 1}.0.0",
        "contributions": [{
            "family": "document_format", "code": code, "label": labels, "contract_version": 2,
            "version": version,
            "wasm": {"media_type": "application/x-native-note", "source_extension": ".native-note",
                     "max_input_bytes": 16384, "max_text_bytes": 16384},
        }],
    }))
    archive = build(source, key)
    with ZipFile(BytesIO(archive)) as files:
        manifest = files.read("manifest.json").decode("utf-8")
    return PluginRelease(code=code, version=f"{version}.0.0", signer=sha256(key.public_key().public_bytes_raw()).hexdigest(),
                         digest=sha256(archive).hexdigest(), manifest=manifest, presets="[]", archive=archive,
                         installed=True, active=False)


@pytest.mark.skipif(
    _NUMERIC_BUILD is None,
    reason="native executable plugin qualification requires numeric packaged host build metadata",
)
@pytest.mark.asyncio
async def test_standalone_serves_only_effective_signed_wasm_formats(committed_database, monkeypatch, tmp_path):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    credentials = {"email": "native-documents@example.com", "password": "Synthetic-native-documents-password-12"}
    key = Ed25519PrivateKey.generate()
    public_key = key.public_key().public_bytes_raw().hex()
    first = _release(tmp_path / "valid", key, 1)
    second = _release(tmp_path / "next", key, 2)
    rejected = _release(tmp_path / "broken", key, 3, valid_starter=False)
    first.active = True
    async with committed_database.begin() as writer:
        access = await writer.scalar(select(Privilege).where(Privilege.code == "DOCUMENT_ACCESS"))
        assert access is not None
        role = Role(code="isolated-native-documents", privileges=[access])
        user = User(email=credentials["email"], hashed_password=encrypt_password(credentials["password"]), is_active=True)
        writer.add_all([role, user, first, second, rejected])
        await writer.flush()
        writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
        writer.add(PluginEvent(release_id=first.id, user_id=user.id, operation="activated", forced=False))
        first_id, second_id, rejected_id = first.id, second.id, rejected.id
        user_id, role_id, privilege_id = user.id, role.id, access.id
        first_url = f"/api/plugins/assets/{first.digest}/{_FORMAT}.mjs"
        second_url = f"/api/plugins/assets/{second.digest}/{_FORMAT}.mjs"
        rejected_url = f"/api/plugins/assets/{rejected.digest}/{_FORMAT}.mjs"

    async with (
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as login_client,
        _standalone(settings.POSTGRES_DB, public_key) as native,
    ):
        anonymous = await native.get(_CATALOGUE)
        assert anonymous.status_code == 401 and anonymous.headers["WWW-Authenticate"] == "Bearer"
        login = await login_client.post("/api/auth/login-json", json=credentials)
        assert login.status_code == 200, login.text
        headers = {"Authorization": f"Bearer {login.json()['access_token']}"}

        [selected] = await _signed_catalogue(native, headers)
        assert (selected["code"], selected["provider"], selected["version"]) == (_FORMAT, _FORMAT, 1)
        assert selected["capabilities"]["editor"] == "native"
        assert selected["plugin_editor"]["module_url"] == first_url
        asset = await native.get(first_url)
        assert asset.status_code == 200 and "version: 1" in asset.text
        assert asset.headers["Content-Type"] == "text/javascript; charset=utf-8"
        assert asset.headers["Cache-Control"] == "no-store"
        assert (await native.get(first_url.replace(f"{_FORMAT}.mjs", "native.unknown.mjs"))).status_code == 404
        assert (await native.get(second_url)).status_code == 404

        async with _standalone(settings.POSTGRES_DB, public_key, approved=False) as unqualified:
            assert await _signed_catalogue(unqualified, headers) == []
            assert (await unqualified.get(first_url)).status_code == 404

        async with committed_database.begin() as writer:
            current, candidate = await writer.get(PluginRelease, first_id), await writer.get(PluginRelease, second_id)
            assert current is not None and candidate is not None
            current.active = False
            await writer.flush()
            candidate.active = True
        # A selected row without a successful activation receipt serves neither the format nor its asset.
        assert await _signed_catalogue(native, headers) == []
        assert (await native.get(first_url)).status_code == 404
        assert (await native.get(second_url)).status_code == 404
        async with committed_database.begin() as writer:
            writer.add(PluginEvent(release_id=second_id, user_id=user_id, operation="activated", forced=False))
        [selected] = await _signed_catalogue(native, headers)
        assert selected["version"] == 2 and selected["plugin_editor"]["module_url"] == second_url
        assert "version: 2" in (await native.get(second_url)).text

        async with committed_database.begin() as writer:
            current, candidate = await writer.get(PluginRelease, second_id), await writer.get(PluginRelease, rejected_id)
            assert current is not None and candidate is not None
            current.active = False
            current.revoked = True
            await writer.flush()
            candidate.active = True
            writer.add(PluginEvent(release_id=rejected_id, user_id=user_id, operation="activated", forced=False))
        # Even with a historical receipt, startup qualifies the exact signed starter with the Rust codec.
        assert await _signed_catalogue(native, headers) == []
        assert (await native.get(second_url)).status_code == 404
        assert (await native.get(rejected_url)).status_code == 404

        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == role_id, RolePrivilege.privilege_id == privilege_id,
            ))
        assert (await native.get(_CATALOGUE, headers=headers)).status_code == 403


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed WASM admission requires numeric packaged host build metadata")
@pytest.mark.asyncio
async def test_standalone_stages_a_signed_wasm_release_with_its_receipt(committed_database, monkeypatch, tmp_path):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    credentials = {"email": "native-install@example.com", "password": "Synthetic-native-install-password-12"}
    key = Ed25519PrivateKey.generate()
    public_key = key.public_key().public_bytes_raw().hex()
    candidate = _release(tmp_path / "candidate", key, 1)
    conflicting = _release(tmp_path / "conflicting", key, 1, valid_starter=False)
    revoked = _release(tmp_path / "revoked", key, 2)
    another_key = Ed25519PrivateKey.generate()
    wrong_publisher = _release(tmp_path / "wrong-publisher", another_key, 3)
    assert candidate.digest != conflicting.digest

    index_origin = "https://catalogue.example.invalid/native/"
    index_key = Ed25519PrivateKey.generate()
    index_public_key = index_key.public_key().public_bytes_raw()
    index_body = json.dumps({
        "format_version": 1, "sequence": 1, "issued_at": "2021-01-01T00:00:00Z",
        "expires_at": "2021-01-02T00:00:00Z", "releases": [], "revoked": [revoked.digest],
    }).encode()
    catalogue = tmp_path / "catalogue"
    catalogue_cache = catalogue / ".remote"
    catalogue_cache.mkdir(parents=True)
    watermark = catalogue_cache / sha256(index_origin.encode() + index_public_key).hexdigest()
    watermark.write_bytes(index_key.sign(index_body) + index_body)
    environment = {
        "PLUGIN_CATALOG_REMOTE_URL": index_origin,
        "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": index_public_key.hex(),
        "PLUGIN_CATALOG_DIRECTORY": str(catalogue),
    }

    async with committed_database.begin() as writer:
        edit = await writer.scalar(select(Privilege).where(Privilege.code == "PLUGIN_EDIT"))
        documents = await writer.scalar(select(Privilege).where(Privilege.code == "DOCUMENT_ACCESS"))
        assert edit is not None and documents is not None
        role = Role(code="isolated-native-plugin-editor", privileges=[edit, documents])
        user = User(email=credentials["email"], hashed_password=encrypt_password(credentials["password"]), is_active=True)
        writer.add_all([role, user])
        await writer.flush()
        writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
        user_id, role_id, edit_id = user.id, role.id, edit.id

    def files(release: PluginRelease):
        assert release.archive is not None
        return {"file": ("signed-wasm.zip", release.archive, "application/zip")}

    async with (
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as login_client,
        _standalone(settings.POSTGRES_DB, public_key, environment=environment) as native,
    ):
        anonymous = await native.post("/api/plugins/install", files=files(candidate))
        assert anonymous.status_code == 401 and anonymous.headers["WWW-Authenticate"] == "Bearer"
        login = await login_client.post("/api/auth/login-json", json=credentials)
        assert login.status_code == 200, login.text
        headers = {"Authorization": f"Bearer {login.json()['access_token']}"}

        async def preview(release: PluginRelease) -> dict:
            response = await native.post("/api/plugins/preview", headers=headers, files=files(release))
            assert response.status_code == 200, response.text
            return response.json()

        async def install(release: PluginRelease, **fields: str) -> httpx.Response:
            return await native.post("/api/plugins/install", headers=headers, files=files(release), data={
                "digest": release.digest, "host_identity": report["host_identity"], **fields,
            })

        report = await preview(candidate)
        assert report["digest"] == candidate.digest and report["signer"] == candidate.signer
        assert report["manifest"]["code"] == _FORMAT and report["compatibility"] == "supported"
        assert report["host_version"] == settings.APP_VERSION and not report["can_force"]

        mismatched = await install(candidate, digest="0" * 64)
        assert mismatched.status_code == 409 and mismatched.json() == {"detail": "preview_changed"}
        invalid_force = await install(candidate, force="true")
        assert invalid_force.status_code == 403 and invalid_force.json() == {"detail": "force_forbidden"}
        invalid_signer = await native.post("/api/plugins/preview", headers=headers, files=files(wrong_publisher))
        assert invalid_signer.status_code == 422 and invalid_signer.json() == {"detail": "invalid_signature"}
        too_large = await native.post("/api/plugins/preview", headers=headers, files={
            "file": ("oversize.zip", b"x" * (MAX_UPLOAD_BYTES + 1), "application/zip"),
        })
        assert too_large.status_code == 413 and too_large.json() == {"detail": "archive_too_large"}
        assert (await preview(revoked))["digest"] == revoked.digest
        denied = await install(revoked)
        assert denied.status_code == 409 and denied.json() == {"detail": "revoked"}

        # A corrupt cached catalogue cannot silently discard previous revocations.
        watermark.write_bytes(b"corrupt")
        unavailable = await install(candidate)
        assert unavailable.status_code == 503 and unavailable.json() == {"detail": "catalog_unavailable"}
        watermark.write_bytes(index_key.sign(index_body) + index_body)
        async with committed_database.begin() as writer:
            assert (await writer.scalars(select(PluginRelease))).all() == []
            await writer.execute(text("""
                CREATE FUNCTION reject_fixture_plugin_receipt() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN
                    RAISE EXCEPTION 'Synthetic private test value must not escape';
                END; $$;
            """))
            await writer.execute(text("""
                CREATE TRIGGER reject_fixture_plugin_receipt BEFORE INSERT ON plugin_events
                FOR EACH ROW EXECUTE FUNCTION reject_fixture_plugin_receipt()
            """))
        evidence = Path("/data/update-diagnostics")
        previous = set(evidence.glob("plugin-install-*.json"))
        assert (await install(candidate)).status_code == 500
        [diagnostic] = set(evidence.glob("plugin-install-*.json")) - previous
        messages = diagnostic.read_text()
        failure = json.loads(messages)
        assert failure["command"] == "plugin.install" and failure["status"] == 500
        assert failure["cause"]["stage"] == "store release and receipt" and failure["cause"]["sqlstate"] == "P0001"
        assert failure["locations"] and "Synthetic private test value" not in messages
        assert diagnostic.stat().st_mode & 0o777 == 0o600

        async with committed_database.begin() as writer:
            assert (await writer.scalars(select(PluginRelease))).all() == []
            assert (await writer.scalars(select(PluginEvent))).all() == []
            await writer.execute(text("DROP TRIGGER reject_fixture_plugin_receipt ON plugin_events"))
            await writer.execute(text("DROP FUNCTION reject_fixture_plugin_receipt()"))
        first, retry = await asyncio.gather(install(candidate), install(candidate))
        assert first.status_code == retry.status_code == 200, (first.text, retry.text)
        release = first.json()
        assert release == retry.json() == {**report, "installed": True, "selected": False, "active": False, "forced": False}
        assert await _signed_catalogue(native, headers) == []
        assert (await native.get(f"/api/plugins/assets/{candidate.digest}/{_FORMAT}.mjs")).status_code == 404

        conflict = await install(conflicting)
        assert conflict.status_code == 409 and conflict.json() == {"detail": "version_conflict"}
        async with _standalone(settings.POSTGRES_DB, another_key.public_key().public_bytes_raw().hex()) as switched:
            attempted = await switched.post("/api/plugins/install", headers=headers, files=files(wrong_publisher), data={
                "digest": wrong_publisher.digest, "host_identity": report["host_identity"],
            })
            assert attempted.status_code == 409 and attempted.json() == {"detail": "publisher_conflict"}

        async with committed_database.begin() as writer:
            [(stored, archive, receipt)] = (await writer.execute(
                select(PluginRelease, PluginRelease.archive, PluginEvent).join(PluginEvent),
            )).all()
            assert stored.digest == candidate.digest and stored.signer == candidate.signer and archive == candidate.archive
            assert stored.installed and not stored.active and stored.forced_host is None
            assert receipt.operation == "installed" and receipt.user_id == user_id and not receipt.forced
            assert receipt.host_identity is None and receipt.host_version is None
            stored.revoked = True
        refused = await install(candidate)
        assert refused.status_code == 409 and refused.json() == {"detail": "revoked"}
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == role_id, RolePrivilege.privilege_id == edit_id,
            ))
        denied_preview = await native.post("/api/plugins/preview", headers=headers, files=files(candidate))
        assert denied_preview.status_code == 403
        assert (await install(candidate)).status_code == 403
        assert (await native.get(_CATALOGUE, headers=headers)).status_code == 200


@pytest.mark.skipif(
    _NUMERIC_BUILD is None or os.environ.get("GALARIS_TEST_PLUGIN_CHROMIUM") != "1",
    reason="requires numeric packaged metadata and the real isolated browser executor",
)
@pytest.mark.asyncio
async def test_standalone_activates_only_a_chromium_qualified_signed_editor(committed_database, tmp_path):
    key = Ed25519PrivateKey.generate()
    credentials = {"email": "native-activation@example.com", "password": "Synthetic-native-activation-password-12"}
    first = _release(tmp_path / "first", key, 1)
    broken = _release(tmp_path / "broken-editor", key, 2, editor=False)
    next_release = _release(tmp_path / "next", key, 3)
    tampered = _release(tmp_path / "tampered", key, 4)
    async with committed_database.begin() as writer:
        edit = await writer.scalar(select(Privilege).where(Privilege.code == "PLUGIN_EDIT"))
        documents = await writer.scalar(select(Privilege).where(Privilege.code == "DOCUMENT_ACCESS"))
        assert edit is not None and documents is not None
        role = Role(code="isolated-native-plugin-activator", privileges=[edit, documents])
        user = User(email=credentials["email"], hashed_password=encrypt_password(credentials["password"]), is_active=True)
        writer.add_all([role, user])
        await writer.flush()
        writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
        user_id, role_id, edit_id = user.id, role.id, edit.id

    def asset(release: PluginRelease) -> str:
        return f"/api/plugins/assets/{release.digest}/{_FORMAT}.mjs"

    async with _standalone(settings.POSTGRES_DB, key.public_key().public_bytes_raw().hex(), timeout=20) as native:
        login = await native.post("/api/auth/login-json", json=credentials)
        assert login.status_code == 200, login.text
        headers = {"Authorization": f"Bearer {login.json()['access_token']}"}

        async def stage(release: PluginRelease) -> dict:
            assert release.archive is not None
            files = {"file": ("release.zip", release.archive, "application/zip")}
            preview = await native.post("/api/plugins/preview", headers=headers, files=files)
            assert preview.status_code == 200, preview.text
            result = await native.post("/api/plugins/install", headers=headers, files=files, data={
                "digest": preview.json()["digest"], "host_identity": preview.json()["host_identity"],
            })
            assert result.status_code == 200 and result.json()["installed"] and not result.json()["selected"], result.text
            return result.json()

        def state(version: str) -> str:
            return f"/api/plugins/{_FORMAT}/{version}/activate"

        async def activate(release: PluginRelease, report: dict) -> httpx.Response:
            return await native.post(state(release.version), headers=headers, json={"host_identity": report["host_identity"]})

        first_report = await stage(first)
        assert (await native.get(asset(first))).status_code == 404
        assert (await native.post(state(first.version), json={"host_identity": first_report["host_identity"]})).status_code == 401
        first_activation = await activate(first, first_report)
        assert first_activation.status_code == 200 and first_activation.json() == {**first_report, "selected": True, "active": True}
        assert (await activate(first, first_report)).json() == first_activation.json()
        assert "version: 1" in (await native.get(asset(first))).text

        broken_report = await stage(broken)
        evidence = Path("/data/update-diagnostics")
        previous = set(evidence.glob("plugin-activate-*.json"))
        refused = await activate(broken, broken_report)
        assert refused.status_code == 409 and refused.json() == {"detail": "activation_error"}, refused.text
        [diagnostic] = set(evidence.glob("plugin-activate-*.json")) - previous
        failure = json.loads(diagnostic.read_text())
        assert failure["cause"]["stage"] == "qualify signed browser modules"
        assert failure["cause"]["reason"] == "Chromium could not load the signed document module"
        assert (await native.get(asset(first))).status_code == 200
        assert (await native.get(asset(broken))).status_code == 404

        tampered_report = await stage(tampered)
        async with committed_database.begin() as writer:
            stored = await writer.scalar(select(PluginRelease).where(PluginRelease.digest == tampered.digest))
            assert stored is not None
            stored.archive = next_release.archive
        refused = await activate(tampered, tampered_report)
        assert refused.status_code == 409 and refused.json() == {"detail": "activation_error"}, refused.text
        assert (await native.get(asset(first))).status_code == 200
        assert (await native.get(asset(tampered))).status_code == 404

        next_report = await stage(next_release)
        result = await activate(next_release, next_report)
        assert result.status_code == 200 and result.json()["active"], result.text
        [selected] = await _signed_catalogue(native, headers)
        assert selected["version"] == 3 and selected["plugin_editor"]["module_url"] == asset(next_release)
        assert (await native.get(asset(first))).status_code == 404
        assert "version: 3" in (await native.get(asset(next_release))).text

        async with committed_database.begin() as writer:
            events = await writer.execute(select(PluginRelease.version, PluginEvent.operation, PluginEvent.user_id)
                                          .join(PluginEvent).order_by(PluginEvent.id))
            assert events.all() == [
                (first.version, "installed", user_id), (first.version, "activated", user_id),
                (broken.version, "installed", user_id), (broken.version, "activation_error", user_id),
                (tampered.version, "installed", user_id), (tampered.version, "activation_error", user_id),
                (next_release.version, "installed", user_id), (first.version, "deactivated", user_id),
                (next_release.version, "activated", user_id),
            ]
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == role_id, RolePrivilege.privilege_id == edit_id,
            ))
        assert (await activate(first, first_report)).status_code == 403


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed WASM withdrawal requires numeric packaged host build metadata")
@pytest.mark.asyncio
async def test_standalone_withdraws_a_wasm_release_without_discarding_document_history(committed_database, tmp_path):
    key = Ed25519PrivateKey.generate()
    public_key = key.public_key().public_bytes_raw().hex()
    active = _release(tmp_path / "active", key, 1)
    revoked = _release(tmp_path / "revoked", key, 2)
    active.active, revoked.revoked = True, True
    credentials = {"email": "native-withdrawal@example.com", "password": "Synthetic-native-withdrawal-password-12"}
    media_type, document_id = "application/x-native-note", uuid4()
    document_content = (b"NOTE\x01\xffsynthetic first revision", b"NOTE\x01\xffsynthetic current revision")
    files = DiskFileDriver(tmp_path / "managed")
    stored_files = []
    for revision, content in enumerate(document_content, 1):
        source = tmp_path / f"synthetic-source-{revision}"
        source.write_bytes(content)
        digest, file_id = sha256(content).hexdigest(), uuid4()
        stored = StoredFile(id=file_id, name=f"synthetic-{revision}.native-note", storage_key=file_key(file_id),
                            sha256=digest, size_bytes=len(content), media_type=media_type)
        files.publish(source, stored.storage_key, size=stored.size_bytes, sha256=stored.sha256)
        source.unlink()
        stored_files.append(stored)
    original, latest = stored_files
    async with committed_database.begin() as writer:
        edit = await writer.scalar(select(Privilege).where(Privilege.code == "PLUGIN_EDIT"))
        documents = await writer.scalar(select(Privilege).where(Privilege.code == "DOCUMENT_ACCESS"))
        assert edit is not None and documents is not None
        role = Role(code="isolated-native-plugin-withdrawal", privileges=[edit, documents])
        user = User(email=credentials["email"], hashed_password=encrypt_password(credentials["password"]), is_active=True)
        writer.add_all([role, user, active, revoked, *stored_files])
        await writer.flush()
        user_id, role_id, edit_id = user.id, role.id, edit.id
        writer.add_all([
            Assignment(user_id=user_id, role_id=role_id, is_default=True),
            PluginEvent(release_id=active.id, user_id=user_id, operation="activated", forced=False),
            PluginEvent(release_id=revoked.id, user_id=user_id, operation="revoked", forced=False),
            Document(id=document_id, title="Synthetic withdrawal fixture", document_format=_FORMAT, format_version=1,
                     provider_code=_FORMAT, storage_kind="file", file_id=latest.id, owner_user_id=user_id, revision=2,
                     content_type="binary", resource_id=str(latest.id), content_hash=latest.sha256,
                     size_bytes=latest.size_bytes, media_type=media_type),
        ])
        await writer.flush()
        for number, stored in enumerate(stored_files, 1):
            writer.add(DocumentRevision(document_id=document_id, revision=number, provider_code=_FORMAT,
                                        storage_kind="file", file_id=stored.id, resource_id=str(stored.id),
                                        format_version=1, content_type="binary", media_type=media_type,
                                        content_hash=stored.sha256, author_user_id=user_id))

    def path(release: PluginRelease, operation: str) -> str:
        return f"/api/plugins/{_FORMAT}/{release.version}/{operation}"

    confirmation = {"host_identity": "0" * 64}
    asset = f"/api/plugins/assets/{active.digest}/{_FORMAT}.mjs"
    async with _standalone(settings.POSTGRES_DB, public_key) as trusted:
        login = await trusted.post("/api/auth/login-json", json=credentials)
        assert login.status_code == 200, login.text
        headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
        assert (await trusted.get(asset)).status_code == 200
        denied = await trusted.post(path(active, "remove"), headers=headers, json=confirmation)
        assert denied.status_code == 409 and denied.json() == {"detail": "deactivate_first"}
        assert (await trusted.get(asset)).status_code == 200
        assert (await trusted.post(path(active, "deactivate"), json=confirmation)).status_code == 401

        # A retired publisher key must not prevent an authorized administrator
        # from withdrawing the durable selection on behalf of trusted replicas.
        other_key = Ed25519PrivateKey.generate().public_key().public_bytes_raw().hex()
        async with _standalone(settings.POSTGRES_DB, other_key) as untrusted:
            withdrawn = await untrusted.post(path(active, "deactivate"), headers=headers, json=confirmation)
            assert withdrawn.status_code == 200, withdrawn.text
            result = withdrawn.json()
            assert result["digest"] == active.digest and result["signer"] == active.signer
            assert result["compatibility"] == "untrusted_publisher" and result["installed"]
            assert not result["selected"] and not result["active"]
            assert (await untrusted.post(path(active, "deactivate"), headers=headers, json=confirmation)).json() == result
        assert (await trusted.get(asset)).status_code == 404
        assert await _signed_catalogue(trusted, headers) == []

        for release, compatibility in ((active, "supported"), (revoked, "revoked")):
            removed = await trusted.post(path(release, "remove"), headers=headers, json=confirmation)
            assert removed.status_code == 200, removed.text
            result = removed.json()
            assert result["digest"] == release.digest and result["compatibility"] == compatibility
            assert not result["installed"] and not result["selected"] and not result["active"] and not result["forced"]
            retry = await trusted.post(path(release, "remove"), headers=headers, json=confirmation)
            assert retry.status_code == 200 and retry.json() == result
        assert (await trusted.get(asset)).status_code == 404
        gone = await trusted.post(path(active, "activate"), headers=headers, json=confirmation)
        assert gone.status_code == 409 and gone.json() == {"detail": "not_installed"}
        assert revoked.archive is not None
        denied = await trusted.post("/api/plugins/install", headers=headers, files={
            "file": ("signed-wasm.zip", revoked.archive, "application/zip"),
        }, data={"digest": revoked.digest, "host_identity": result["host_identity"]})
        assert denied.status_code == 409 and denied.json() == {"detail": "revoked"}

        async with committed_database.begin() as writer:
            preserved = await writer.get(Document, document_id)
            assert preserved is not None and preserved.owner_user_id == user_id
            assert (preserved.document_format, preserved.format_version, preserved.revision, preserved.file_id) == (
                _FORMAT, 1, 2, latest.id,
            )
            history = (await writer.scalars(
                select(DocumentRevision).where(DocumentRevision.document_id == document_id).order_by(DocumentRevision.revision),
            )).all()
            assert [(item.revision, item.file_id, item.content_hash) for item in history] == [
                (1, original.id, original.sha256), (2, latest.id, latest.sha256),
            ]
            for entry, content in zip(stored_files, document_content, strict=True):
                row = await writer.get(StoredFile, entry.id)
                assert row is not None and row.deleted_at is None and row.purged_at is None
                assert files.path(row.storage_key).read_bytes() == content
            release_rows = (await writer.execute(
                select(PluginRelease.version, PluginRelease.revoked, PluginRelease.archive,
                       PluginRelease.digest, PluginRelease.signer, PluginRelease.installed).order_by(PluginRelease.version),
            )).all()
            assert release_rows == [
                (active.version, False, None, active.digest, active.signer, False),
                (revoked.version, True, None, revoked.digest, revoked.signer, False),
            ]
            events = await writer.execute(select(PluginRelease.version, PluginEvent.operation, PluginEvent.user_id)
                                          .join(PluginEvent).order_by(PluginEvent.id))
            assert events.all() == [
                (active.version, "activated", user_id), (revoked.version, "revoked", user_id),
                (active.version, "deactivated", user_id), (active.version, "removed", user_id),
                (revoked.version, "removed", user_id),
            ]
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == role_id, RolePrivilege.privilege_id == edit_id,
            ))
        for operation in ("deactivate", "remove"):
            assert (await trusted.post(path(active, operation), headers=headers, json=confirmation)).status_code == 403


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed WASM inventory requires numeric packaged host build metadata")
@pytest.mark.asyncio
async def test_standalone_plugin_inventory_exposes_versions_provenance_and_effective_state(committed_database, tmp_path):
    key = Ed25519PrivateKey.generate()
    public_key = key.public_key().public_bytes_raw().hex()
    active = _release(tmp_path / "active", key, 1)
    staged = _release(tmp_path / "staged", key, 2)
    revoked = _release(tmp_path / "retained", key, 10)
    active.active, revoked.revoked, revoked.installed, revoked.archive = True, True, False, None
    credentials = {"email": "native-inventory@example.com", "password": "Synthetic-native-inventory-password-12"}
    non_wasm = "native.declarative-note"
    source = tmp_path / "unsupported"
    (source / "backend").mkdir(parents=True)
    (source / "frontend").mkdir()
    labels = {"en": "Synthetic declarative note", "fr": "Note déclarative synthétique"}
    (source / "manifest.json").write_text(json.dumps({
        "format_version": 3, "code": non_wasm, "version": "1.0.0", "label": labels, "description": labels,
        "minimum_galaris_version": "0.0.0", "maximum_galaris_version_exclusive": "999.0.0",
        "contributions": [{"family": "document_format", "code": non_wasm, "label": labels,
                           "contract_version": 2, "version": 1}],
    }))
    (source / f"backend/{non_wasm}.json").write_bytes(b'{"codec":"png"}')
    (source / f"frontend/{non_wasm}.mjs").write_text("export function createFormat() { return {}; }")
    archive = build(source, key)
    with ZipFile(BytesIO(archive)) as files:
        manifest = files.read("manifest.json").decode()
    unsupported = PluginRelease(code=non_wasm, version="1.0.0", signer=active.signer, digest=sha256(archive).hexdigest(),
                                manifest=manifest, presets="[]", archive=archive, installed=True, active=True)
    async with committed_database.begin() as writer:
        access = await writer.scalar(select(Privilege).where(Privilege.code == "PLUGIN_ACCESS"))
        edit = await writer.scalar(select(Privilege).where(Privilege.code == "PLUGIN_EDIT"))
        assert access is not None and edit is not None
        role = Role(code="isolated-native-plugin-inventory", privileges=[access])
        user = User(email=credentials["email"], hashed_password=encrypt_password(credentials["password"]), is_active=True)
        writer.add_all([role, user, active, staged, revoked, unsupported])
        await writer.flush()
        user_id, role_id, access_id, edit_id = user.id, role.id, access.id, edit.id
        writer.add_all([
            Assignment(user_id=user_id, role_id=role_id, is_default=True),
            PluginEvent(release_id=active.id, user_id=user_id, operation="activated", forced=False),
            PluginEvent(release_id=staged.id, user_id=user_id, operation="installed", forced=False),
            PluginEvent(release_id=revoked.id, user_id=user_id, operation="revoked", forced=False),
        ])

    async with _standalone(settings.POSTGRES_DB, public_key) as native:
        plugins, plugin = "/api/plugins", f"/api/plugins/{_FORMAT}"
        for path in (plugins, plugin):
            anonymous = await native.get(path)
            assert anonymous.status_code == 401 and anonymous.headers["WWW-Authenticate"] == "Bearer"
        login = await native.post("/api/auth/login-json", json=credentials)
        assert login.status_code == 200, login.text
        headers = {"Authorization": f"Bearer {login.json()['access_token']}"}

        async def inventory() -> list[Release]:
            response = await native.get(plugins, headers=headers)
            assert response.status_code == 200, response.text
            assert all("archive" not in row and "presets" not in row for row in response.json())
            return [Release.model_validate(row) for row in response.json()]

        async def detail() -> PluginDetail:
            response = await native.get(plugin, headers=headers)
            assert response.status_code == 200, response.text
            return PluginDetail.model_validate(response.json())

        listed, unmanaged = await inventory()
        assert unmanaged.manifest.code == non_wasm and unmanaged.compatibility == "unsupported_runtime"
        assert unmanaged.installed and unmanaged.selected and not unmanaged.active and not unmanaged.can_force
        assert listed.manifest.code == _FORMAT and listed.manifest.version == active.version
        assert listed.digest == active.digest and listed.signer == active.signer
        assert listed.compatibility == "supported" and listed.installed and listed.selected and listed.active
        state = await detail()
        assert state.code == _FORMAT
        assert [(release.manifest.version, release.installed, release.selected, release.active, release.compatibility) for
                release in state.releases if isinstance(release, Release)] == [
            (revoked.version, False, False, False, "revoked"),
            (staged.version, True, False, False, "supported"),
            (active.version, True, True, True, "supported"),
        ]
        assert [(item.version, item.operation) for item in state.events] == [
            (revoked.version, "revoked"), (staged.version, "installed"), (active.version, "activated"),
        ]
        missing = await native.get("/api/plugins/native.missing", headers=headers)
        assert missing.status_code == 404 and missing.json() == {"detail": "not_found"}
        switch = f"{plugin}/{active.version}/deactivate"
        assert (await native.post(switch, headers=headers, json={"host_identity": listed.host_identity})).status_code == 403

        # A persisted selection is historical provenance, not permission to
        # report an effective editor when its exact saved archive no longer matches.
        async with committed_database.begin() as writer:
            row = await writer.get(PluginRelease, active.id)
            assert row is not None
            row.archive = staged.archive
            writer.add_all(PluginEvent(release_id=(active.id if number % 2 == 0 else staged.id),
                                       user_id=user_id, operation="activation_error", forced=False) for number in range(52))
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == role_id, RolePrivilege.privilege_id == access_id,
            ))
            writer.add(RolePrivilege(role_id=role_id, privilege_id=edit_id))
        blocked, _ = await inventory()
        assert blocked.digest == active.digest and blocked.selected and not blocked.active
        history = (await detail()).events
        assert len(history) == 50 and all(entry.operation == "activation_error" for entry in history)
        assert [entry.version for entry in history[:2]] == [staged.version, active.version]
        assert (await native.post(switch, headers=headers, json={"host_identity": listed.host_identity})).status_code == 200
        current, _ = await inventory()
        assert current.digest == staged.digest and not current.selected and current.installed
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == role_id, RolePrivilege.privilege_id == edit_id,
            ))
        for path in (plugins, plugin):
            assert (await native.get(path, headers=headers)).status_code == 403


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed WASM catalogue requires numeric packaged host build metadata")
@pytest.mark.asyncio
async def test_standalone_catalogue_binds_local_and_https_downloads_to_signed_revocations(
    committed_database, tmp_path, remote_catalogue_tls,
):
    from aiohttp import web

    publisher_key = Ed25519PrivateKey.generate()
    public_key = publisher_key.public_key().public_bytes_raw().hex()
    index_key = Ed25519PrivateKey.generate()
    index_public_key = index_key.public_key().public_bytes_raw()
    local = _release(tmp_path / "source-local", publisher_key, 1)
    remote = _release(tmp_path / "source-remote", publisher_key, 2)
    tombstone = _release(tmp_path / "source-retired", publisher_key, 3)
    other = _release(tmp_path / "source-symlink", publisher_key, 4)
    assert local.archive is not None and remote.archive is not None
    directory = tmp_path / "mirror"
    directory.mkdir()
    (directory / "local.zip").write_bytes(local.archive)
    (directory / "invalid.zip").write_bytes(b"synthetic invalid archive")
    (directory / "retained.zip").write_bytes(tombstone.archive)
    (tmp_path / "outside.zip").write_bytes(other.archive)
    (directory / "outside.zip").symlink_to(tmp_path / "outside.zip")
    tombstone.revoked, tombstone.installed, tombstone.archive = True, False, None
    credentials = {"email": "native-catalogue@example.com", "password": "Synthetic-native-catalogue-password-12"}
    async with committed_database.begin() as writer:
        access = await writer.scalar(select(Privilege).where(Privilege.code == "PLUGIN_ACCESS"))
        edit = await writer.scalar(select(Privilege).where(Privilege.code == "PLUGIN_EDIT"))
        assert access is not None and edit is not None
        role = Role(code="isolated-native-plugin-catalogue", privileges=[access])
        user = User(email=credentials["email"], hashed_password=encrypt_password(credentials["password"]), is_active=True)
        writer.add_all([role, user, tombstone])
        await writer.flush()
        writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
        role_id, edit_id = role.id, edit.id

    requests = []
    now = datetime.now(timezone.utc)
    mode, body, signature = "online", b"", b""

    def publish(sequence: int, revoked: tuple[str, ...] = (), *, expired: bool = False) -> bytes:
        nonlocal body, signature
        body = json.dumps({
            "format_version": 1, "sequence": sequence,
            "issued_at": (now - timedelta(hours=2) if expired else now - timedelta(minutes=1)).isoformat(),
            "expires_at": (now - timedelta(hours=1) if expired else now + timedelta(hours=1)).isoformat(),
            "releases": [{"manifest": json.loads(remote.manifest), "digest": remote.digest, "signer": remote.signer}],
            "revoked": list(revoked),
        }).encode()
        signature = index_key.sign(body)
        return signature + body

    async def upstream(request):
        requests.append(request.path)
        assert request.headers["Accept-Encoding"] == "identity"
        path = request.match_info["path"]
        if mode == "offline":
            return web.Response(status=503)
        if mode == "redirect" and path == "index.sig":
            return web.Response(status=307, headers={"Location": "/plugins/never.sig"})
        if path == "index.sig":
            return web.Response(body=signature)
        if path == "index.json":
            return web.Response(body=body)
        if path == f"archives/{remote.digest}.zip":
            if mode == "revoke_during_download":
                publish(2, (remote.digest,))
            return web.Response(body=local.archive if mode == "wrong_archive" else remote.archive)
        return web.Response(status=404)

    app = web.Application()
    app.router.add_get("/plugins/{path:.+}", upstream)
    serve, ca_file = remote_catalogue_tls
    origin = await serve(app)
    initial = publish(1)
    mirror_only = {"PLUGIN_CATALOG_DIRECTORY": str(directory), "PLUGIN_CATALOG_REMOTE_URL": "", "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": ""}
    with_remote = {**mirror_only, "PLUGIN_CATALOG_REMOTE_URL": origin,
                   "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": index_public_key.hex(), "SSL_CERT_FILE": str(ca_file)}
    root = "/api/plugins/catalog"
    async with _standalone(settings.POSTGRES_DB, public_key, environment=with_remote) as configured:
        assert (await configured.get(root)).status_code == 401
        login = await configured.post("/api/auth/login-json", json=credentials)
        assert login.status_code == 200, login.text
        headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
        assert (await configured.get(root, headers=headers)).status_code == 403
        assert (await configured.get(f"{root}/{remote.digest}", headers=headers)).status_code == 403
        assert requests == []
        async with committed_database.begin() as writer:
            writer.add(RolePrivilege(role_id=role_id, privilege_id=edit_id))

        async def list_digests(client: httpx.AsyncClient) -> set[str]:
            response = await client.get(root, headers=headers)
            assert response.status_code == 200, response.text
            return {entry["digest"] for entry in response.json()}

        async with _standalone(settings.POSTGRES_DB, public_key, environment=mirror_only) as offline:
            result = await offline.get(root, headers=headers)
            assert result.status_code == 200, result.text
            [report] = result.json()
            assert report["digest"] == local.digest and report["signer"] == local.signer
            download = await offline.get(f"{root}/{local.digest}", headers=headers)
            assert download.status_code == 200 and download.content == local.archive
            assert download.headers["Content-Type"] == "application/zip" and download.headers["Cache-Control"] == "no-store"
            files = {"file": ("signed-wasm.zip", download.content, "application/zip")}
            preview = await offline.post("/api/plugins/preview", headers=headers, files=files)
            assert preview.json() == report
            installed = await offline.post("/api/plugins/install", headers=headers, files=files, data={
                "digest": report["digest"], "host_identity": report["host_identity"],
            })
            assert installed.status_code == 200 and installed.json()["installed"] and not installed.json()["active"]
            conflict = _release(tmp_path / "conflicting-mirror", publisher_key, 1, valid_starter=False)
            conflicting_path = directory / "conflicting.zip"
            conflicting_path.write_bytes(conflict.archive)
            assert (await offline.get(root, headers=headers)).json() == {"detail": "catalog_unavailable"}
            conflicting_path.unlink()
        assert requests == []
        # A durable tombstone short-circuits even the configured HTTP route.
        assert (await configured.get(f"{root}/{tombstone.digest}", headers=headers)).status_code == 404
        assert requests == []

        async with _standalone(settings.POSTGRES_DB, public_key, environment={
            **with_remote, "PLUGIN_CATALOG_REMOTE_URL": origin.replace("https:", "http:", 1),
        }) as disallowed:
            assert (await disallowed.get(root, headers=headers)).status_code == 503
            assert requests == []

        assert await list_digests(configured) == {local.digest, remote.digest}
        watermark = directory / ".remote" / sha256(origin.encode() + index_public_key).hexdigest()
        assert watermark.read_bytes() == initial
        result = await configured.get(f"{root}/{remote.digest}", headers=headers)
        assert result.status_code == 200 and result.content == remote.archive
        mode = "wrong_archive"
        assert (await configured.get(f"{root}/{remote.digest}", headers=headers)).status_code == 503
        mode = "redirect"
        requests.clear()
        assert await list_digests(configured) == {local.digest, remote.digest}
        assert requests == ["/plugins/index.sig"]
        mode = "offline"
        assert await list_digests(configured) == {local.digest, remote.digest}

        mode = "revoke_during_download"
        denied = await configured.get(f"{root}/{remote.digest}", headers=headers)
        assert denied.status_code == 404 and denied.json() == {"detail": "not_found"}
        accepted = signature + body
        assert watermark.read_bytes() == accepted
        mode = "online"
        publish(3)  # Higher sequence cannot remove a cumulative signed revocation.
        assert await list_digests(configured) == {local.digest}
        assert watermark.read_bytes() == accepted
        requests.clear()
        assert (await configured.get(f"{root}/{remote.digest}", headers=headers)).status_code == 404
        assert requests == []

        # The expiry of an already accepted index hides its listings but not its
        # signed revocations, even for an otherwise valid local mirror.
        watermark.write_bytes(publish(4, (remote.digest, local.digest), expired=True))
        mode = "offline"
        assert await list_digests(configured) == set()
        requests.clear()
        assert (await configured.get(f"{root}/{local.digest}", headers=headers)).status_code == 404
        assert requests == []
        watermark.write_bytes(b"corrupt")
        unavailable = await configured.get(root, headers=headers)
        assert unavailable.status_code == 503 and unavailable.json() == {"detail": "catalog_unavailable"}
        assert requests == []


@pytest.mark.skipif(
    _NUMERIC_BUILD is None or os.environ.get("GALARIS_TEST_PLUGIN_REVOCATION_WORKER") != "1",
    reason="native worker uses the real one-minute schedule and a synthetic isolated HTTPS publisher",
)
@pytest.mark.asyncio
async def test_standalone_worker_restores_and_reconciles_revocations_without_catalogue_requests(
    committed_database, tmp_path, remote_catalogue_tls,
):
    from aiohttp import web

    publisher = Ed25519PrivateKey.generate()
    public_key = publisher.public_key().public_bytes_raw().hex()
    signer = Ed25519PrivateKey.generate()
    signing_key = signer.public_key().public_bytes_raw()
    already = _release(tmp_path / "initial", publisher, 1, code="native.initial")
    cache_retry = _release(tmp_path / "cache-retry", publisher, 1, code="native.cache-retry")
    pending = _release(tmp_path / "pending", publisher, 1, code="native.pending")
    retained = _release(tmp_path / "retained", publisher, 1, code="native.retained")
    releases = (already, cache_retry, pending, retained)
    async with committed_database.begin() as writer:
        for release in releases:
            release.active = True
        writer.add_all(releases)
        await writer.flush()
        writer.add_all(PluginEvent(release_id=release.id, operation="activated", forced=False) for release in releases)

    now = datetime.now(timezone.utc)

    def index(sequence, revoked, *, expired=False):
        body = json.dumps({
            "format_version": 1, "sequence": sequence,
            "issued_at": (now - timedelta(hours=2) if expired else now - timedelta(minutes=1)).isoformat(),
            "expires_at": (now - timedelta(hours=1) if expired else now + timedelta(hours=1)).isoformat(),
            "releases": [], "revoked": revoked,
        }).encode()
        return signer.sign(body), body

    expired = b"".join(index(1, [already.digest], expired=True))
    queued = b"".join(index(2, [already.digest, cache_retry.digest], expired=True))
    invalid_sig, invalid_body = index(4, [already.digest, cache_retry.digest, retained.digest])
    valid_sig, valid_body = index(3, [already.digest, cache_retry.digest, pending.digest])
    invalid_received, transient_received, complete_valid = asyncio.Event(), asyncio.Event(), asyncio.Event()
    requests = []
    phase = "transient"

    async def upstream(request):
        requests.append(request.path)
        if phase == "transient":
            transient_received.set()
            return web.Response(status=503)
        if phase == "invalid":
            if request.path.endswith("index.sig"):
                return web.Response(body=bytes([invalid_sig[0] ^ 1]) + invalid_sig[1:])
            invalid_received.set()
            return web.Response(body=invalid_body)
        if request.path.endswith("index.sig"):
            return web.Response(body=valid_sig)
        complete_valid.set()
        return web.Response(body=valid_body)

    app = web.Application()
    app.router.add_get("/plugins/{path:.+}", upstream)
    serve, ca_file = remote_catalogue_tls
    origin = await serve(app)
    directory = tmp_path / "mirror"
    cache = directory / ".remote"
    cache.mkdir(parents=True)
    watermark = cache / sha256(origin.encode() + signing_key).hexdigest()
    watermark.write_bytes(expired)
    environment = {
        "PLUGIN_CATALOG_DIRECTORY": str(directory), "PLUGIN_CATALOG_REMOTE_URL": origin,
        "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": signing_key.hex(), "SSL_CERT_FILE": str(ca_file),
    }

    def asset(release):
        return f"/api/plugins/assets/{release.digest}/{release.code}.mjs"

    async def states():
        async with committed_database() as reader:
            rows = await reader.execute(select(PluginRelease.digest, PluginRelease.active, PluginRelease.revoked)
                                        .where(PluginRelease.digest.in_([release.digest for release in releases])))
            return {digest: (active, revoked) for digest, active, revoked in rows}

    async with _standalone(settings.POSTGRES_DB, public_key, environment=environment) as native:
        assert requests == []
        assert (await native.get(asset(already))).status_code == 404
        assert (await native.get(asset(cache_retry))).status_code == 200
        assert (await native.get(asset(pending))).status_code == 200
        assert (await native.get(asset(retained))).status_code == 200
        assert await states() == {already.digest: (False, True), cache_retry.digest: (True, False),
                                  pending.digest: (True, False), retained.digest: (True, False)}

        # A watermark may already be durable on disk while its database receipt
        # is still pending. The next cycle applies it before attempting HTTPS.
        watermark.write_bytes(queued)

        async with asyncio.timeout(75):
            await transient_received.wait()
        assert watermark.read_bytes() == queued
        assert (await states())[cache_retry.digest] == (False, True)
        assert (await native.get(asset(cache_retry))).status_code == 404
        assert (await native.get(asset(pending))).status_code == 200
        phase = "invalid"
        async with asyncio.timeout(75):
            await invalid_received.wait()
        assert watermark.read_bytes() == queued
        assert (await native.get(asset(retained))).status_code == 200
        phase = "valid"
        async with asyncio.timeout(75):
            await complete_valid.wait()
        async with asyncio.timeout(8):
            while (await states())[pending.digest] == (True, False):
                await asyncio.sleep(0.05)
        assert watermark.read_bytes() == valid_sig + valid_body
        assert await states() == {already.digest: (False, True), cache_retry.digest: (False, True),
                                  pending.digest: (False, True), retained.digest: (True, False)}
        assert (await native.get(asset(pending))).status_code == 404
        assert (await native.get(asset(retained))).status_code == 200
        assert requests == ["/plugins/index.sig", "/plugins/index.sig", "/plugins/index.json",
                            "/plugins/index.sig", "/plugins/index.json"]

    requests.clear()
    async with _standalone(settings.POSTGRES_DB, public_key, environment=environment) as restarted:
        assert (await restarted.get(asset(pending))).status_code == 404
        assert (await restarted.get(asset(retained))).status_code == 200
        assert requests == []
    async with _standalone(settings.POSTGRES_DB, public_key, environment={
        **environment, "PLUGIN_CATALOG_REMOTE_URL": "", "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": "",
    }) as disconnected:
        assert (await disconnected.get(asset(pending))).status_code == 404
        assert requests == []
    async with committed_database() as reader:
        receipts = await reader.execute(select(PluginRelease.digest, PluginEvent.user_id).join(PluginEvent)
                                        .where(PluginEvent.operation == "revoked").order_by(PluginEvent.id))
        assert receipts.all() == [(already.digest, None), (cache_retry.digest, None), (pending.digest, None)]


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed REST admission requires numeric packaged host build metadata")
@pytest.mark.asyncio
async def test_standalone_signed_rest_presets_never_provision_local_services(committed_database, tmp_path):
    from app.services.schemas import ServicePublic
    from app.services.service_catalog import ServiceCatalog

    key = Ed25519PrivateKey.generate()
    labels = {"en": "Synthetic REST definitions", "fr": "Définitions REST synthétiques"}
    code = "native.rest-collection"
    preset_code = "synthetic-archives"
    catalogue_path = "/api/services/catalog"
    password = "Synthetic-rest-preset-password-12"

    def bundle(path: str, plugin: str, name: str, *, missing_secret: bool = False) -> bytes:
        source = tmp_path / path
        (source / "services").mkdir(parents=True)
        (source / "manifest.json").write_text(json.dumps({
            "format_version": 1, "code": plugin, "version": "1.0.0",
            "label": labels, "description": labels,
            "minimum_galaris_version": "0.0.0", "maximum_galaris_version_exclusive": "999.0.0",
            "contributions": [{
                "family": "service_preset", "code": name, "label": labels, "contract_version": 1,
            }],
        }))
        params = {
            "url": {"label": "Site", "default": "https://archives.example.invalid"},
            "mode": {"default": "history", "options": [{"value": "history"}]},
        }
        if not missing_secret:
            params["api_token"] = {"type": "password"}
        (source / f"services/{name}.yaml").write_text(json.dumps({
            "code": name, "label": labels["en"], "catalog": {"version": "1.0.0", "minimum_galaris_version": "0.0.0"},
            "capabilities": ["rest.api"],
            "rest_config": {"base_url": "${connection:url}", "auth": {"type": "bearer"}},
            "connection_schema": {"params": params},
        }))
        return build(source, key)

    archive = bundle("primary", code, preset_code)
    conflict_code = "native.second-collection"
    conflict = bundle("conflict", conflict_code, preset_code)
    bundled_code = "native.shadow-catalogue"
    shadow = bundle("shadow", bundled_code, "gitlab")
    malformed = bundle("bad-config", "native.invalid-rest", preset_code, missing_secret=True)

    async with committed_database.begin() as writer:
        for actor, privilege_code in [("plugin", "PLUGIN_EDIT"), ("editor", "SERVICE_EDIT"), ("reader", "SERVICE_ACCESS")]:
            privilege = await writer.scalar(select(Privilege).where(Privilege.code == privilege_code))
            assert privilege is not None
            role = Role(code=f"fixture-native-rest-{actor}", privileges=[privilege])
            user = User(email=f"fixture-native-rest-{actor}@example.com", hashed_password=encrypt_password(password),
                        is_active=True)
            writer.add_all([role, user])
            await writer.flush()
            writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))

    def files(data: bytes):
        return {"file": ("synthetic-services.zip", data, "application/zip")}

    async with _standalone(settings.POSTGRES_DB, key.public_key().public_bytes_raw().hex(), approved=False) as native:
        async def login(actor: str):
            result = await native.post("/api/auth/login-json", json={
                "email": f"fixture-native-rest-{actor}@example.com", "password": password,
            })
            assert result.status_code == 200, result.text
            return {"Authorization": f"Bearer {result.json()['access_token']}"}

        plugin, editor, reader = await asyncio.gather(login("plugin"), login("editor"), login("reader"))

        async def presets():
            response = await native.get(catalogue_path, headers=reader)
            assert response.status_code == 200, response.text
            view = ServiceCatalog.model_validate(response.json())
            assert view.source == "bundled"
            assert any(row.definition.code == "gitlab" and row.compatible for row in view.entries)
            return [row for row in view.entries if row.definition.code == preset_code]

        async def stage(data: bytes):
            preview = await native.post("/api/plugins/preview", headers=plugin, files=files(data))
            assert preview.status_code == 200, preview.text
            assert preview.json()["compatibility"] == "supported"
            confirmation = {name: preview.json()[name] for name in ("digest", "host_identity")}
            installed = await native.post("/api/plugins/install", headers=plugin, files=files(data), data=confirmation)
            assert installed.status_code == 200 and installed.json()["installed"] and not installed.json()["active"]
            return installed.json()

        async def change(plugin_code: str, receipt: dict, action: str):
            return await native.post(f"/api/plugins/{plugin_code}/1.0.0/{action}", headers=plugin,
                                     json={"host_identity": receipt["host_identity"]})

        assert (await native.get(catalogue_path)).status_code == 401
        assert (await native.get(catalogue_path, headers=plugin)).status_code == 403
        assert (await native.post("/api/plugins/preview", headers=editor, files=files(archive))).status_code == 403
        rejected = await native.post("/api/plugins/preview", headers=plugin, files=files(malformed))
        assert rejected.status_code == 422 and rejected.json() == {"detail": "invalid_bundle"}
        staged = await stage(archive)
        assert not await presets()
        activated = await change(code, staged, "activate")
        assert activated.status_code == 200 and activated.json()["active"], activated.text
        assert (await change(code, staged, "activate")).json() == activated.json()
        retry = await native.post("/api/plugins/install", headers=plugin, files=files(archive), data={
            name: staged[name] for name in ("digest", "host_identity")
        })
        assert retry.status_code == 200 and retry.json() == activated.json()
        async with committed_database.begin() as writer:
            assert await writer.scalar(text("SELECT count(*) FROM services WHERE code = :code"), {"code": preset_code}) == 0
            stored = await writer.scalar(select(PluginRelease).where(PluginRelease.code == code))
            assert stored is not None and stored.active
            await writer.refresh(stored, ["archive"])
            assert stored.archive == archive
            assert json.loads(stored.presets)[0]["catalog"]["plugin_code"] == code
            stored.archive = conflict  # Still a genuine signature, but for another archived release.
        assert not await presets()
        hidden = await native.get(f"/api/plugins/{code}", headers=plugin)
        [release] = PluginDetail.model_validate(hidden.json()).releases
        assert release.selected and not release.active
        async with committed_database.begin() as writer:
            stored = await writer.scalar(select(PluginRelease).where(PluginRelease.code == code))
            assert stored is not None
            stored.archive = archive

        [preset] = await presets()
        assert preset.compatible and preset.definition.catalog is not None
        assert preset.definition.catalog.plugin_code == code and preset.definition.catalog.plugin_version == "1.0.0"
        definition = preset.definition.model_dump(mode="json")
        for denied in [plugin, reader]:
            assert (await native.post("/api/services", headers=denied, json=definition)).status_code == 403
        assert (await native.post("/api/services", headers=editor,
                                  json={**definition, "label": "ＧＡＬＡＲＩＳ archive"})).status_code == 422
        forbidden_default = json.loads(json.dumps(definition))
        forbidden_default["connection_schema"]["params"]["api_token"]["default"] = "synthetic-not-a-credential"
        assert (await native.post("/api/services", headers=editor, json=forbidden_default)).status_code == 422

        for plugin_code, data in [(conflict_code, conflict), (bundled_code, shadow)]:
            collision = await change(plugin_code, await stage(data), "activate")
            assert collision.status_code == 409 and collision.json() == {"detail": "preset_conflict"}, collision.text
        assert len(await presets()) == 1

        save = {**definition, "label": "Independently edited local label"}
        responses = await asyncio.gather(*(native.post("/api/services", headers=editor, json=save) for _ in range(2)))
        assert sorted(response.status_code for response in responses) == [201, 409], [r.text for r in responses]
        created = next(response for response in responses if response.status_code == 201)
        service = ServicePublic.model_validate(created.json())
        assert service.catalog is not None and service.catalog.plugin_code == code
        assert service.label == save["label"] and service.has_api and not service.has_mcp
        assert service.global_params["api_token"].secret and not service.global_params["api_token"].configured
        assert service.global_params["url"].value == "https://archives.example.invalid"
        assert service.global_params["mode"].value == "history"

        assert (await change(code, staged, "remove")).status_code == 409
        deactivated = await change(code, staged, "deactivate")
        assert deactivated.status_code == 200 and not deactivated.json()["selected"], deactivated.text
        assert not await presets()
        removed = await change(code, staged, "remove")
        assert removed.status_code == 200 and not removed.json()["installed"], removed.text

    async with committed_database.begin() as writer:
        row = (await writer.execute(text("SELECT label, catalog FROM services WHERE id = :id"), {"id": service.id})).one()
        assert row.label == "Independently edited local label" and row.catalog["plugin_code"] == code
        assert await writer.scalar(text("SELECT count(*) FROM connections WHERE service_id = :id"), {"id": service.id}) == 0
        stored = await writer.scalar(select(PluginRelease).where(PluginRelease.code == code))
        assert stored is not None and not stored.active and not stored.installed
        await writer.refresh(stored, ["archive"])
        assert stored.archive is None
        operations = await writer.scalars(select(PluginEvent.operation).where(PluginEvent.release_id == stored.id)
                                          .order_by(PluginEvent.id))
        assert list(operations) == ["installed", "activated", "deactivated", "removed"]


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed HTTP file plugins require packaged host metadata")
@pytest.mark.asyncio
async def test_standalone_signed_http_file_provider_checks_account_and_live_revocation(committed_database, tmp_path):
    from aiohttp import web
    from aiohttp.test_utils import TestServer

    from app.agent.models import Agent, Title
    from app.connection.models import Connection, ConnectionParam
    from app.file_share.resource_contracts import ResourceDescriptor, ResourceListing
    from app.services.models import Service
    from app.services.schemas import ServicePublic
    from app.services.service_catalog import ServiceCatalog
    from core.util import get_encryption_service

    key = Ed25519PrivateKey.generate()
    index_key = Ed25519PrivateKey.generate()
    public_key = key.public_key().public_bytes_raw().hex()
    public_index = index_key.public_key().public_bytes_raw()
    code, scheme = "native.files", "synthetic-archives"
    preset_code = "synthetic-archive-preset"
    preview_code = "native.preview-note"
    note = b"Synthetic note, r\xc3\xa9vision 1"
    labels = {"en": "Synthetic HTTP Files", "fr": "Fichiers HTTP synthétiques"}
    capability = f"{code}.file_share"
    password = "Synthetic-file-owner-password-73"
    requests: list[tuple[str, str, str]] = []
    waiting = False
    started, finish = asyncio.Event(), asyncio.Event()

    async def fileserver(request):
        token = request.headers.get("Authorization", "")
        requests.append((request.method, request.path, token))
        if token not in {"Bearer fixture-account-one", "Bearer fixture-account-two"}:
            raise web.HTTPUnauthorized()
        body = b"Account one" if token.endswith("one") else b"Account two"
        if request.path.endswith("/source.rust-note"):
            body = note
        elif request.path.endswith("/large.rust-note"):
            body = b"x" * 16_385
        elif request.path.endswith("/binary.rust-note"):
            body = b"\xff"
        if waiting and request.method == "GET":
            started.set()
            await finish.wait()
        return web.Response(body=body, content_type="text/plain", headers={"ETag": '"synthetic-file"'})

    origin = "https://catalogue.example.invalid/native-files/"
    catalogue = tmp_path / "catalogue"
    cache = catalogue / ".remote"
    cache.mkdir(parents=True)
    watermark = cache / sha256(origin.encode() + public_index).hexdigest()

    def publish(sequence: int, revoked: list[str]) -> None:
        body = json.dumps({
            "format_version": 1, "sequence": sequence, "issued_at": "2021-01-01T00:00:00Z",
            "expires_at": "2021-01-02T00:00:00Z", "releases": [], "revoked": revoked,
        }).encode()
        pending = watermark.with_suffix(".update")
        pending.write_bytes(index_key.sign(body) + body)
        pending.rename(watermark)

    def signed_release(path: Path, version: str, valid: bool) -> bytes:
        (path / "backend").mkdir(parents=True)
        (path / "services").mkdir()
        (path / "manifest.json").write_text(json.dumps({
            "format_version": 3, "code": code, "version": version,
            "label": labels, "description": labels,
            "minimum_galaris_version": "0.0.0", "maximum_galaris_version_exclusive": "999.0.0",
            "contributions": [
                {"family": "file_share_protocol", "code": code, "label": labels, "contract_version": 2},
                {"family": "service_preset", "code": preset_code, "label": labels, "contract_version": 1},
            ],
        }))
        (path / f"backend/{code}.json").write_text(json.dumps({
            "protocol": "http_files",
            "files": ["note.txt", "docs/été.txt", "docs/source.rust-note", "large.rust-note", "binary.rust-note"]
            if valid else ["../outside.txt"],
        }))
        (path / f"services/{preset_code}.yaml").write_text(json.dumps({
            "code": preset_code, "label": labels["en"], "capabilities": [capability],
            "catalog": {"version": version, "minimum_galaris_version": "0.0.0"},
            "file_share_config": {"service": code, "base_url": "https://archive.example.invalid",
                                  "param_map": {"token": "token"}},
            "connection_schema": {"params": {"token": {"type": "password"}}},
        }))
        return build(path, key)

    def signed_preview(path: Path, version: str, module: bytes) -> bytes:
        (path / "backend").mkdir(parents=True)
        (path / "manifest.json").write_text(json.dumps({
            "format_version": 3, "code": preview_code, "version": version,
            "label": labels, "description": labels,
            "minimum_galaris_version": "0.0.0", "maximum_galaris_version_exclusive": "999.0.0",
            "contributions": [{
                "family": "preview_converter", "code": preview_code, "label": labels, "contract_version": 2,
                "wasm": {"source_extension": ".rust-note", "max_input_bytes": 16384, "max_output_bytes": 16384},
            }],
        }))
        (path / "backend" / f"{preview_code}.wasm").write_bytes(module)
        return build(path, key)

    archive = signed_release(tmp_path / "valid", "1.0.0", True)
    invalid_archive = signed_release(tmp_path / "invalid", "2.0.0", False)
    converter = signed_preview(tmp_path / "preview", "1.0.0", Path("/opt/galaris/samples/preview-note.wasm").read_bytes())
    invalid_converter = signed_preview(tmp_path / "bad-preview", "2.0.0", b"\x00asm\x01\x00\x00\x00")
    active_digest = sha256(archive).hexdigest()
    publish(1, [])
    environment = {
        "PLUGIN_CATALOG_REMOTE_URL": origin,
        "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": public_index.hex(),
        "PLUGIN_CATALOG_DIRECTORY": str(catalogue),
    }
    app = web.Application()
    for path in ["note.txt", "docs/été.txt", "docs/source.rust-note", "large.rust-note", "binary.rust-note"]:
        app.router.add_get(f"/storage/{path}", fileserver)
    async with TestServer(app) as provider:
        async with committed_database.begin() as writer:
            title = Title(label="Synthetic HTTP File title", gender="X")
            writer.add(title)
            await writer.flush()
            agents: dict[str, int] = {}
            for name, privilege_name in [
                ("admin", "PLUGIN_EDIT"), ("one", "FILE_ACCESS"), ("two", "FILE_EDIT"),
                ("editor", "SERVICE_EDIT"), ("viewer", "SERVICE_ACCESS"),
            ]:
                privilege = await writer.scalar(select(Privilege).where(Privilege.code == privilege_name))
                assert privilege is not None
                role = Role(code=f"fixture-signed-files-{name}", privileges=[privilege])
                user = User(email=f"fixture-signed-files-{name}@example.com",
                            hashed_password=encrypt_password(password), is_active=True)
                writer.add_all([role, user])
                await writer.flush()
                writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
                if name in {"one", "two"}:
                    agent = Agent(user_id=user.id, title_id=title.id, code=f"fixture-signed-files-{name}",
                                  first_name="Synthetic", last_name="File reader", agent_driver="internal")
                    writer.add(agent)
                    await writer.flush()
                    agents[name] = agent.id
            service = Service(
                code=scheme, label="Previously configured local file service", capabilities=[capability],
                messenger_config=None,  # Ordinary Python creation persists explicit JSON null.
                file_share_config={"service": code, "base_url": str(provider.make_url("/storage")),
                                   "param_map": {"token": "token"}},
                connection_schema={"params": {"token": {"type": "password"}}},
            )
            writer.add(service)
            await writer.flush()
            service_id = service.id
            accounts: dict[str, int] = {}
            for name, agent_id in agents.items():
                account = Connection(service_id=service_id, agent_id=agent_id, active=True)
                writer.add(account)
                await writer.flush()
                writer.add(ConnectionParam(connection_id=account.id, param_name="token",
                           param_value=get_encryption_service().encrypt(f"fixture-account-{name}")))
                accounts[name] = account.id

        async def login(client, name):
            response = await client.post("/api/auth/login-json", json={
                "email": f"fixture-signed-files-{name}@example.com", "password": password,
            })
            assert response.status_code == 200, response.text
            return {"Authorization": f"Bearer {response.json()['access_token']}"}

        def upload(blob):
            return {"file": ("file-provider.zip", blob, "application/zip")}

        info, entries, content = [f"/api/file-share/browser/{route}" for route in ("info", "entries", "content")]

        def resource(name: str, path="note.txt", **extras):
            return {"agent_id": agents[name], "uri": f"{scheme}://{path}", **extras}

        async with _standalone(settings.POSTGRES_DB, public_key, approved=False, environment=environment) as native:
            admin = await login(native, "admin")
            report = await native.post("/api/plugins/preview", headers=admin, files=upload(archive))
            assert report.status_code == 200 and report.json()["compatibility"] == "native_publisher_required"

        async with _standalone(settings.POSTGRES_DB, public_key, environment=environment) as native:
            admin, one, two, editor, viewer = await asyncio.gather(*(
                login(native, name) for name in ("admin", "one", "two", "editor", "viewer")
            ))
            services_path, catalogue_path = "/api/services", "/api/services/catalog"
            manual = {
                "code": "synthetic-manual-files",
                "label": "Manually configured files",
                "file_share_config": {"service": code, "base_url": str(provider.make_url("/storage")),
                                      "param_map": {"token": "token"}},
                "connection_schema": {"params": {"token": {"type": "password"}}},
            }

            async def catalogue_entries():
                listing = await native.get(catalogue_path, headers=viewer)
                assert listing.status_code == 200, listing.text
                return [entry for entry in ServiceCatalog.model_validate(listing.json()).entries
                        if entry.definition.code == preset_code]

            async def stage(blob):
                result = await native.post("/api/plugins/preview", headers=admin, files=upload(blob))
                assert result.status_code == 200 and result.json()["compatibility"] == "supported", result.text
                confirmation = {name: result.json()[name] for name in ("digest", "host_identity")}
                installed = await native.post("/api/plugins/install", headers=admin, files=upload(blob), data=confirmation)
                assert installed.status_code == 200 and not installed.json()["selected"], installed.text
                return confirmation

            async def change(version, confirmation, plugin=code, action="activate"):
                return await native.post(f"/api/plugins/{plugin}/{version}/{action}", headers=admin,
                                         json={"host_identity": confirmation["host_identity"]})

            assert (await native.get(info, params=resource("one"))).status_code == 401
            assert (await native.get(info, headers=admin, params=resource("one"))).status_code == 403
            assert (await native.get(info, headers=two, params=resource("one"))).status_code == 404
            confirmation = await stage(archive)
            assert (await native.get(info, headers=one, params=resource("one"))).status_code == 422
            assert not await catalogue_entries()
            assert (await native.post(services_path, headers=editor, json=manual)).status_code == 409
            activated = await change("1.0.0", confirmation)
            assert activated.status_code == 200 and activated.json()["active"], activated.text
            failed = await change("2.0.0", await stage(invalid_archive))
            assert failed.status_code == 409 and failed.json() == {"detail": "activation_error"}, failed.text
            assert requests == []  # Metadata qualification does not open a user's configured connection.

            [signed] = await catalogue_entries()
            assert signed.compatible and signed.definition.catalog is not None
            assert signed.definition.catalog.plugin_code == code and signed.definition.catalog.plugin_version == "1.0.0"
            copied = signed.definition.model_dump(mode="json")
            copied.update(code="synthetic-local-files", label="Edited local file service")
            copied["file_share_config"]["base_url"] = str(provider.make_url("/storage"))
            async with committed_database.begin() as writer:
                assert await writer.scalar(select(Service).where(Service.code == preset_code)) is None
                assert await writer.scalar(select(Service).where(Service.code == copied["code"])) is None
            for denied in [admin, viewer]:
                assert (await native.post(services_path, headers=denied, json=copied)).status_code == 403
            bad_secret = json.loads(json.dumps(copied))
            bad_secret["connection_schema"]["params"]["token"]["default"] = "synthetic-forbidden-default"
            assert (await native.post(services_path, headers=editor, json=bad_secret)).status_code == 422
            forged = {**copied, "catalog": {**copied["catalog"], "plugin_version": "2.0.0"}}
            assert (await native.post(services_path, headers=editor, json=forged)).status_code == 409
            result = await native.post(services_path, headers=editor, json=copied)
            assert result.status_code == 201, result.text
            active_copy = ServicePublic.model_validate(result.json())
            assert active_copy.label == "Edited local file service" and active_copy.capabilities == [capability]
            assert active_copy.catalog == signed.definition.catalog
            assert active_copy.has_file_share and not active_copy.has_api
            assert active_copy.global_params["token"].secret and not active_copy.global_params["token"].configured
            assert (await native.post(services_path, headers=editor, json=copied)).status_code == 409
            authored = await native.post(services_path, headers=editor, json=manual)
            assert authored.status_code == 201 and authored.json()["catalog"] is None, authored.text
            assert requests == []  # Explicit persistence also never connects to a provider.

            metadata = await native.get(info, headers=one, params=resource("one"))
            assert metadata.status_code == 200, metadata.text
            file = ResourceDescriptor.model_validate(metadata.json())
            assert file.media_type == "text/plain" and file.size == 11 and file.etag == '"synthetic-file"'
            assert file.capabilities == ["copy", "info", "read"]

            page = await native.get(entries, headers=one, params=resource("one", "", limit=1))
            assert page.status_code == 200, page.text
            first = ResourceListing.model_validate(page.json())
            assert first.truncated and first.next_cursor and [row.uri for row in first.entries] == [f"{scheme}://binary.rust-note"]
            nested = await native.get(entries, headers=one, params=resource("one", "docs/"))
            assert nested.status_code == 200, nested.text
            assert {row["uri"] for row in nested.json()["entries"]} == {
                f"{scheme}://docs/source.rust-note", f"{scheme}://docs/%C3%A9t%C3%A9.txt",
            }

            response = await native.get(content, headers=one, params=resource("one"))
            assert response.status_code == 200 and response.content == b"Account one", response.text
            assert response.headers["cache-control"] == "private, no-store"
            response = await native.get(content, headers={**two, "Range": "bytes=0-6"}, params=resource("two"))
            assert response.status_code == 206 and response.content == b"Account"
            assert response.headers["content-range"] == "bytes 0-6/11"
            assert (await native.get(content, headers=two, params=resource("two"))).content == b"Account two"

            count = len(requests)
            assert (await native.get(content, headers=two, params=resource("one"))).status_code == 404
            assert (await native.get(content, headers=one, params=resource("one", "missing.txt"))).status_code == 404
            assert len(requests) == count  # Neither another agent nor an undeclared file reaches the provider.

            preview_path = resource("one", "docs/source.rust-note")
            original_path = {**preview_path, "preview": "false"}
            assert (await native.get(content, headers=one, params=preview_path)).status_code == 422
            assert (await native.get(content, headers=one, params=original_path)).content == note
            preview_receipt = await stage(converter)
            assert (await native.get(content, headers=one, params=preview_path)).status_code == 422
            preview_active = await change("1.0.0", preview_receipt, plugin=preview_code)
            assert preview_active.status_code == 200 and preview_active.json()["active"], preview_active.text
            status = await native.get(f"/api/plugins/{preview_code}", headers=admin)
            [current] = PluginDetail.model_validate(status.json()).releases
            assert current.active and current.digest == preview_receipt["digest"]

            converted = await native.get(content, headers=one, params=preview_path)
            assert converted.status_code == 200 and converted.content == note.upper(), converted.text
            assert converted.headers["content-type"] == "text/plain; charset=utf-8"
            assert converted.headers["content-disposition"].endswith("preview.txt")
            assert converted.headers["content-security-policy"] == "sandbox; default-src 'none'"
            partial = await native.get(content, headers={**one, "Range": "bytes=0-8"}, params=preview_path)
            assert partial.status_code == 206 and partial.content == note.upper()[:9]
            assert (await native.get(content, headers=two, params=preview_path)).status_code == 404
            assert (await native.get(content, headers=one, params=original_path)).content == note
            for path in ["large.rust-note", "binary.rust-note"]:
                assert (await native.get(content, headers=one, params=resource("one", path))).status_code == 422
            assert (await native.get(content, headers=one,
                                     params=resource("one", "binary.rust-note", preview="false"))).content == b"\xff"

            bad_preview = await change("2.0.0", await stage(invalid_converter), plugin=preview_code)
            assert bad_preview.status_code == 409 and bad_preview.json() == {"detail": "activation_error"}
            assert (await native.get(content, headers=one, params=preview_path)).content == note.upper()

            # Keep the source provider active and withdraw only the converter
            # while the original is being fetched for a preview.
            waiting = True
            started.clear()
            finish.clear()
            interrupted = asyncio.create_task(native.get(content, headers=one, params=preview_path))
            try:
                await asyncio.wait_for(started.wait(), timeout=5)
                withdrawn = await change("1.0.0", preview_receipt, plugin=preview_code, action="deactivate")
                assert withdrawn.status_code == 200 and not withdrawn.json()["active"], withdrawn.text
            finally:
                finish.set()
            withheld = await interrupted
            assert withheld.status_code == 404 and note.upper() not in withheld.content
            waiting = False
            withdrawn = await change("1.0.0", preview_receipt, plugin=preview_code, action="remove")
            assert withdrawn.status_code == 200 and not withdrawn.json()["installed"], withdrawn.text
            assert (await native.get(content, headers=one, params=preview_path)).status_code == 422
            assert (await native.get(content, headers=one, params=original_path)).content == note

            waiting = True
            started.clear()
            finish.clear()
            pending = asyncio.create_task(native.get(content, headers=one, params=resource("one")))
            try:
                await asyncio.wait_for(started.wait(), timeout=5)
                publish(2, [active_digest])
            finally:
                finish.set()
            cutoff = await pending
            assert cutoff.status_code in {404, 422} and b"Account one" not in cutoff.content
            count = len(requests)
            assert (await native.get(info, headers=one, params=resource("one"))).status_code == 422
            assert not await catalogue_entries()
            stale = {**copied, "code": "synthetic-stale-copy"}
            assert (await native.post(services_path, headers=editor, json=stale)).status_code == 409
            assert len(requests) == count

        # The accepted expired signed watermark is still binding after restart.
        async with _standalone(settings.POSTGRES_DB, public_key, environment=environment) as native:
            state = await native.get(f"/api/plugins/{code}", headers=admin)
            assert state.status_code == 200, state.text
            release = next(row for row in PluginDetail.model_validate(state.json()).releases if row.digest == active_digest)
            assert release.compatibility == "revoked" and not release.selected and not release.active
            removed = await native.post(f"/api/plugins/{code}/1.0.0/remove", headers=admin,
                                        json={"host_identity": release.host_identity})
            assert removed.status_code == 200 and not removed.json()["installed"], removed.text
            assert (await native.get(content, headers=one, params=resource("one"))).status_code == 422
            assert len(requests) == count

    async with committed_database.begin() as writer:
        local_copy = await writer.get(Service, service_id)
        assert local_copy is not None and local_copy.capabilities == [capability]
        saved = await writer.get(Service, active_copy.id)
        assert saved is not None and saved.label == "Edited local file service"
        assert saved.catalog == signed.definition.catalog.model_dump(mode="json")
        assert await writer.scalar(select(Connection).where(Connection.service_id == active_copy.id)) is None
        assert await writer.scalar(select(Service).where(Service.code == stale["code"])) is None
        kept = list(await writer.scalars(select(Connection).where(Connection.service_id == service_id)))
        assert {account.id for account in kept if account.active} == set(accounts.values())
        row = await writer.scalar(select(PluginRelease).where(PluginRelease.digest == active_digest))
        assert row is not None and row.revoked and not row.installed
        operations = await writer.scalars(select(PluginEvent.operation).where(PluginEvent.release_id == row.id)
                                          .order_by(PluginEvent.id))
        assert list(operations) == ["installed", "activated", "revoked", "removed"]


@pytest.mark.asyncio
async def test_standalone_document_attachment_list_uses_active_manifest_and_storage_names(committed_database):
    from app.document.models import DocumentAttachment
    from app.document.schemas import DocumentAttachmentPublic
    from app.memory.models import MemoryItem

    key = Ed25519PrivateKey.generate()
    owner_email = "fixture-attachment-index-owner@example.com"
    password = "Synthetic-attachment-index-password-19"
    doc_id, empty_doc_id, indexed_id, missing_file_id, retained_id, memory_id = (uuid4() for _ in range(6))

    def entry(identity, created):
        return {"id": str(identity), "created_at": created, "name": "manifest.txt", "media_type": "text/plain",
                "size_bytes": 12}

    async with committed_database.begin() as writer:
        privilege = await writer.scalar(select(Privilege).where(Privilege.code == "DOCUMENT_ACCESS"))
        assert privilege is not None
        role = Role(code="fixture-attachment-index-reader", privileges=[privilege])
        user = User(email=owner_email, hashed_password=encrypt_password(password), is_active=True)
        writer.add_all([role, user])
        await writer.flush()
        writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
        for doc, manifest in ((doc_id, {
            "document_attachments": [
                entry(missing_file_id, "2026-01-02T00:00:00Z"),
                entry("not-a-uuid", "2026-01-01T00:00:00Z"),
                entry(uuid4(), "2026-30-02T00:00:00Z"),
                {**entry(uuid4(), "2026-01-01T00:00:00Z"), "size_bytes": -1},
                {**entry(str(indexed_id).upper(), "2026-01-02T01:00:00+02:00"), "memory_item_id": str(uuid4())},
            ],
            "retained_document_attachments": [entry(retained_id, "2026-01-01T00:00:00Z")],
        }), (empty_doc_id, {})):
            writer.add(Document(id=doc, owner_user_id=user.id, title="Synthetic attachment index",
                                provider_code="native", resource_id=str(doc), content="", size_bytes=0,
                                content_hash=sha256(b"").hexdigest(), metadata_=manifest))
        writer.add(MemoryItem(
            id=memory_id, node_kind="attachment", owner_user_id=user.id, source_managed=True,
            managed_source_kind="attachment", managed_source_ref=str(indexed_id), memory_read_only=True,
            memory_resource_id=str(memory_id), memory_content="", memory_content_hash=sha256(b"").hexdigest(),
        ))
        await writer.flush()
        writer.add_all([
            DocumentAttachment(id=indexed_id, document_id=doc_id, active=True, memory_item_id=memory_id),
            DocumentAttachment(id=retained_id, document_id=doc_id, active=False),
            StoredFile(id=indexed_id, name="registered.txt", media_type="text/plain", size_bytes=12,
                       sha256=sha256(b"unused bytes").hexdigest(), backend="disk", storage_key=file_key(indexed_id),
                       deleted_at=datetime.now(timezone.utc)),
        ])

    async with _standalone(settings.POSTGRES_DB, key.public_key().public_bytes_raw().hex()) as native:
        login = await native.post("/api/auth/login-json", json={"email": owner_email, "password": password})
        assert login.status_code == 200, login.text
        headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
        response = await native.get(f"/api/documents/{doc_id}/attachments", headers=headers)
        assert response.status_code == 200, response.text
        entries = [DocumentAttachmentPublic.model_validate(value) for value in response.json()]
        assert [(entry.id, entry.name, entry.memory_item_id) for entry in entries] == [
            (indexed_id, "registered.txt", memory_id), (missing_file_id, "manifest.txt", None),
        ]
        empty = await native.get(f"/api/documents/{empty_doc_id}/attachments", headers=headers)
        assert empty.status_code == 200 and empty.json() == []
        assert (await native.get(f"/api/documents/{uuid4()}/attachments", headers=headers)).status_code == 404


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed WASM conversion needs packaged host metadata")
@pytest.mark.asyncio
async def test_standalone_document_attachment_uses_live_acl_and_signed_preview(committed_database, native_storage_mounts, tmp_path):
    from app.agent.models import Agent, Title
    from app.document.models import DocumentAttachment
    from app.document.schemas import DocumentAttachmentPublic
    from app.share import ShareEffectiveAccess, ShareGrant
    from core.team import TeamModel, TeamUserModel

    key = Ed25519PrivateKey.generate()
    labels = {"en": "Synthetic document note converter", "fr": "Convertisseur de note synthétique"}
    plugin_code = "native.document-preview"
    (tmp_path / "backend").mkdir()
    (tmp_path / "manifest.json").write_text(json.dumps({
        "format_version": 3, "code": plugin_code, "version": "1.0.0",
        "label": labels, "description": labels,
        "minimum_galaris_version": "0.0.0", "maximum_galaris_version_exclusive": "999.0.0",
        "contributions": [{
            "family": "preview_converter", "code": plugin_code, "label": labels, "contract_version": 2,
            "wasm": {"source_extension": ".rust-note", "max_input_bytes": 16384, "max_output_bytes": 16384},
        }],
    }))
    (tmp_path / f"backend/{plugin_code}.wasm").write_bytes(Path("/opt/galaris/samples/preview-note.wasm").read_bytes())
    archive = build(tmp_path, key)
    password = "Synthetic-document-attachment-password-17"
    doc_id, attached, retained, unrelated = [uuid4() for _ in range(4)]
    raw = b"Synthetic text for the last r\xc3\xa9vision."
    active_bytes = {
        "active": raw, "retained": b"return 'synthetic';", "unrelated": b"not owned by this document",
        "html": b"<!doctype html><h1>Synthetic</h1><script>window.synthetic=true</script>",
        "svg": b'<svg xmlns="http://www.w3.org/2000/svg"><script>window.synthetic=true</script></svg>',
        "large": b"x" * 16_385,
    }
    applied = {"active": attached, "retained": retained, "unrelated": unrelated,
               "html": uuid4(), "svg": uuid4(), "large": uuid4()}
    names = {"active": "renamed.rust-note", "retained": "kept.js", "unrelated": "unrelated.txt",
             "html": "synthetic.html", "svg": "synthetic.svg", "large": "large.rust-note"}
    mime = {"active": "application/octet-stream", "retained": "application/javascript", "unrelated": "text/plain",
            "html": "text/html", "svg": "image/svg+xml", "large": "application/octet-stream"}
    created = datetime.now(timezone.utc).isoformat()
    paths = {}
    for kind, uuid in applied.items():
        path = native_storage_mounts.managed / file_key(uuid)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(active_bytes[kind])
        paths[kind] = path

    def metadata(kind):
        return {"id": str(applied[kind]), "name": f"old-{kind}", "media_type": mime[kind],
                "size_bytes": len(active_bytes[kind]), "created_at": created}

    async with committed_database.begin() as writer:
        users = {}
        for role, privileges in [("admin", ["PLUGIN_EDIT"]), ("owner", ["DOCUMENT_ACCESS"]),
                                 ("delegate", ["DOCUMENT_ACCESS"]), ("team-member", ["DOCUMENT_EDIT"])]:
            assigned = [await writer.scalar(select(Privilege).where(Privilege.code == code)) for code in privileges]
            assert all(assigned)
            configured = Role(code=f"fixture-document-attachment-{role}", privileges=assigned)
            user = User(email=f"fixture-document-attachment-{role}@example.com",
                        hashed_password=encrypt_password(password), is_active=True)
            writer.add_all([configured, user])
            await writer.flush()
            writer.add(Assignment(user_id=user.id, role_id=configured.id, is_default=True))
            users[role] = user.id
        team = TeamModel(name="Synthetic attachment read team")
        title = Title(label="Synthetic attachment agent", gender="X")
        writer.add_all([team, title])
        await writer.flush()
        owners = [TeamUserModel(team_id=team.id, user_id=users[role]) for role in ("owner", "team-member")]
        agent = Agent(user_id=users["delegate"], title_id=title.id, code="synthetic-document-reader",
                      first_name="Synthetic", last_name="Attachment agent", agent_driver="internal")
        body = "<p>Synthetic attachment document.</p>"
        doc = Document(id=doc_id, owner_user_id=users["owner"], title="Synthetic attachment document",
                       provider_code="native", resource_id=str(doc_id), content=body,
                       content_hash=sha256(body.encode()).hexdigest(), size_bytes=len(body),
                       metadata_={"document_attachments": [metadata(kind) for kind in ("active", "html", "svg", "large")],
                                  "retained_document_attachments": [metadata("retained")]})
        doc.group_access = 1
        writer.add_all([*owners, agent, doc])
        await writer.flush()
        share_id, agent_id, team_id = doc.share_id, agent.id, team.id
        writer.add_all([
            ShareGrant(share_id=share_id, agent_id=agent_id, can_write=False),
            DocumentAttachment(id=attached, document_id=doc_id, active=True),
            DocumentAttachment(id=retained, document_id=doc_id, active=False),
        ])
        for kind, uuid in applied.items():
            writer.add(StoredFile(id=uuid, name=names[kind], media_type=mime[kind], size_bytes=len(active_bytes[kind]),
                                  sha256=sha256(active_bytes[kind]).hexdigest(), backend="disk", storage_key=file_key(uuid)))

    async with _standalone(settings.POSTGRES_DB, key.public_key().public_bytes_raw().hex()) as native:
        async def login(role):
            response = await native.post("/api/auth/login-json", json={
                "email": f"fixture-document-attachment-{role}@example.com", "password": password,
            })
            assert response.status_code == 200, response.text
            return {"Authorization": f"Bearer {response.json()['access_token']}"}

        admin, owner, delegate, member = await asyncio.gather(*(login(role) for role in users))
        attachments = f"/api/documents/{doc_id}/attachments"
        attachment = f"/api/documents/{doc_id}/attachments/{attached}"
        keep = f"/api/documents/{doc_id}/attachments/{retained}"
        alien = f"/api/documents/{doc_id}/attachments/{unrelated}"
        assert (await native.get(attachment)).status_code == 401
        assert (await native.get(attachment, headers=admin)).status_code == 403
        assert (await native.get(attachment, headers=delegate)).status_code == 403
        assert (await native.get(attachment, headers=owner, params={"agent_id": agent_id})).status_code == 404
        assert (await native.get(attachment, headers=delegate, params={"agent_id": agent_id})).content == raw
        assert (await native.get(attachment, headers=member)).content == raw
        assert (await native.get(alien, headers=owner)).status_code == 404
        assert (await native.get(attachments)).status_code == 401
        assert (await native.get(attachments, headers=admin)).status_code == 403
        assert (await native.get(attachments, headers=delegate)).status_code == 403
        assert (await native.get(attachments, headers=owner, params={"agent_id": agent_id})).status_code == 404
        listed = await native.get(attachments, headers=delegate, params={"agent_id": agent_id})
        assert listed.status_code == 200, listed.text
        enumerated = {entry["id"]: entry["name"] for entry in listed.json()}
        assert enumerated == {str(applied[kind]): names[kind] for kind in ("active", "html", "svg", "large")}
        assert (await native.get(attachments, headers=member)).json() == listed.json()

        async with committed_database.begin() as writer:
            await writer.execute(delete(TeamUserModel).where(
                TeamUserModel.team_id == team_id, TeamUserModel.user_id == users["team-member"],
            ))
            writer.add(ShareEffectiveAccess(share_id=share_id, user_id=users["team-member"], can_write=False))
        assert (await native.get(attachment, headers=member)).status_code == 403
        assert (await native.get(attachments, headers=member)).status_code == 403
        async with committed_database.begin() as writer:
            writer.add(ShareGrant(share_id=share_id, user_id=users["team-member"], can_write=False))
        assert (await native.get(attachment, headers=member)).content == raw
        assert (await native.get(attachments, headers=member)).json() == listed.json()

        info = await native.get(f"{attachment}/info", headers=owner)
        assert info.status_code == 200, info.text
        display = DocumentAttachmentPublic.model_validate(info.json())
        assert display.id == attached and display.name == "renamed.rust-note" and display.size_bytes == len(raw)
        original = await native.get(attachment, headers=owner)
        assert original.status_code == 200 and original.content == raw, original.text
        assert original.headers["content-disposition"].startswith("inline;")
        partial = await native.get(attachment, headers={**owner, "Range": "bytes=0-8"})
        assert partial.status_code == 206 and partial.content == raw[:9]
        assert partial.headers["content-range"] == f"bytes 0-8/{len(raw)}"
        historical = await native.get(keep, headers=owner)
        assert historical.content == active_bytes["retained"]
        assert historical.headers["content-type"] == "text/plain; charset=utf-8"
        assert historical.headers["content-disposition"].startswith("attachment;")
        for kind, content_type in [("html", "text/html; charset=utf-8"), ("svg", "image/svg+xml")]:
            document_asset = await native.get(f"/api/documents/{doc_id}/attachments/{applied[kind]}", headers=owner)
            assert document_asset.status_code == 200 and document_asset.content == active_bytes[kind]
            assert document_asset.headers["content-type"] == content_type
            assert document_asset.headers["x-content-type-options"] == "nosniff"
            assert document_asset.headers["content-security-policy"] == (
                "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:"
            )

        # A registered UUID must still be a regular file beneath the bound volume.
        paths["active"].unlink()
        paths["active"].symlink_to(paths["unrelated"])
        try:
            refused = await native.get(attachment, headers=owner)
            assert refused.status_code == 503 and active_bytes["unrelated"] not in refused.content
        finally:
            paths["active"].unlink()
            paths["active"].write_bytes(raw)

        preview = {"preview": True}
        assert (await native.get(attachment, headers=owner, params=preview)).content == raw
        upload = {"file": ("signed-preview.zip", archive, "application/zip")}
        report = await native.post("/api/plugins/preview", headers=admin, files=upload)
        assert report.status_code == 200 and report.json()["compatibility"] == "supported", report.text
        host = report.json()["host_identity"]
        staged = await native.post("/api/plugins/install", headers=admin, files=upload,
                                   data={"digest": report.json()["digest"], "host_identity": host})
        assert staged.status_code == 200 and not staged.json()["active"]
        assert (await native.get(attachment, headers=owner, params=preview)).content == raw

        async def lifecycle(action):
            return await native.post(f"/api/plugins/{plugin_code}/1.0.0/{action}", headers=admin, json={"host_identity": host})

        active = await lifecycle("activate")
        assert active.status_code == 200 and active.json()["active"], active.text
        view = await native.get(attachment, headers=member, params=preview)
        assert view.status_code == 200 and view.content == raw.upper(), view.text
        assert view.headers["content-type"] == "text/plain; charset=utf-8"
        assert view.headers["content-disposition"].endswith("preview.txt")
        assert view.headers["content-security-policy"] == "sandbox; default-src 'none'"
        assert view.headers["cache-control"] == "private, no-store"
        oversized = f"/api/documents/{doc_id}/attachments/{applied['large']}"
        limited = await native.get(oversized, headers=owner, params=preview)
        assert limited.status_code == 422 and limited.json()["detail"] == "Preview input exceeds the plugin's declared size"
        assert (await native.get(oversized, headers=owner)).content == active_bytes["large"]
        assert (await native.get(attachment, headers=delegate, params=preview)).status_code == 403
        assert (await native.get(attachment, headers=owner)).content == raw

        assert (await lifecycle("deactivate")).status_code == 200
        assert (await lifecycle("remove")).status_code == 200
        assert (await native.get(attachment, headers=owner, params=preview)).content == raw
        assert (await native.get(keep, headers=owner)).content == active_bytes["retained"]
        assert paths["active"].read_bytes() == raw
