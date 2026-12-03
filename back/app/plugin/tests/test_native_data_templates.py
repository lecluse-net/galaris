"""Download signed Data models through the route used by the Plugin card."""

from hashlib import sha256
import json

from aiohttp import web
from aiohttp.test_utils import TestServer
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
import pytest
from sqlalchemy import select, update

from app.plugin.models import PluginRelease
from core.settings import settings
from plugins.sample.package import build

from .test_native_document_plugin import _NUMERIC_BUILD, _standalone
from .test_plugins import _change, _install, _login, _preview, _upload, client as client


PLUGIN = "native.inventory-templates"
TEMPLATE = f"{PLUGIN}.sheet"
ROUTE = f"/api/plugins/{PLUGIN}/templates/{TEMPLATE}"
FIRST = '[\n  {"title": "échantillon", "quantity": 1}\n]\n'.encode()
SECOND = '{ "quantity": 2, "title": "révisé" }\r\n'.encode()


def _archive(root, publisher, version, source, manifest_version=2):
    (root / "data").mkdir(parents=True)
    labels = {"en": "Synthetic inventory template", "fr": "Modèle d'inventaire synthétique"}
    (root / "manifest.json").write_text(json.dumps({
        "format_version": manifest_version, "code": PLUGIN, "version": version,
        "label": labels, "description": labels,
        "minimum_galaris_version": "0.0.0", "maximum_galaris_version_exclusive": "999.0.0",
        "contributions": [{"family": "data_template", "code": TEMPLATE, "label": labels, "contract_version": 1}],
    }))
    (root / "data" / f"{TEMPLATE}.json").write_bytes(source)
    return build(root, publisher)


def _download(response, content):
    assert response.status_code == 200, response.text
    assert response.content == content
    assert response.headers["content-type"] == "application/json"
    assert response.headers["cache-control"] == "no-store"
    assert response.headers["content-disposition"] == f'attachment; filename="{TEMPLATE}.json"'
    assert response.headers["content-length"] == str(len(content))


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed template qualification requires packaged host metadata")
@pytest.mark.asyncio
async def test_native_downloads_the_existing_effective_signed_template(client, monkeypatch, tmp_path):
    """Use the historical activation as the witness, independent of native preview admission."""
    key = Ed25519PrivateKey.generate()
    trusted = key.public_key().public_bytes_raw().hex()
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", {"native": trusted})
    monkeypatch.setattr(settings, "PLUGIN_EXECUTABLE_PUBLISHERS", [])
    monkeypatch.setattr(settings, "PLUGIN_CATALOG_REMOTE_URL", "")
    monkeypatch.setattr(settings, "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY", "")
    admin = await _login(client, "PLUGIN_EDIT")
    reader = await _login(client, "PLUGIN_ACCESS")
    archive = _archive(tmp_path / "legacy", key, "1.0.0", FIRST)
    receipt = await _preview(client, admin, archive)
    assert receipt["compatibility"] == "supported"
    assert (await _install(client, admin, archive, receipt)).status_code == 200
    assert (await _change(client, admin, receipt, "activate")).json()["active"]
    _download(await client.get(ROUTE, headers=reader), FIRST)

    async with _standalone(settings.POSTGRES_DB, trusted, approved=False, environment={
        "PLUGIN_CATALOG_REMOTE_URL": "", "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": "",
    }) as native:
        _download(await native.get(ROUTE, headers=reader), FIRST)


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed template qualification requires packaged host metadata")
@pytest.mark.asyncio
async def test_native_template_activation_changes_only_the_effective_download(committed_database, tmp_path):
    key, index_key = Ed25519PrivateKey.generate(), Ed25519PrivateKey.generate()
    trusted = key.public_key().public_bytes_raw().hex()
    index_public = index_key.public_key().public_bytes_raw()
    local_catalogue = tmp_path / "catalogue"
    cache = local_catalogue / ".remote"
    cache.mkdir(parents=True)
    requested = []

    async def inert(request):
        requested.append(request.path)
        return web.Response(status=418)

    mock = web.Application()
    mock.router.add_get("/{path:.*}", inert)
    async with TestServer(mock) as catalogue:
        origin = str(catalogue.make_url("/models/").with_scheme("https"))
        watermark = cache / sha256(origin.encode() + index_public).hexdigest()
        async with _standalone(settings.POSTGRES_DB, trusted, approved=False, environment={
            "PLUGIN_CATALOG_DIRECTORY": str(local_catalogue), "PLUGIN_CATALOG_REMOTE_URL": origin,
            "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": index_public.hex(),
        }) as native:
            editor = await _login(native, "PLUGIN_EDIT")
            reader = await _login(native, "PLUGIN_ACCESS")
            unrelated = await _login(native, "DOCUMENT_EDIT")
            native.cookies.clear()

            original = _archive(tmp_path / "first", key, "1.0.0", FIRST)
            first = await _preview(native, editor, original)
            assert first["compatibility"] == "supported" and first["digest"] == sha256(original).hexdigest()
            assert (await _install(native, editor, original, first)).status_code == 200
            assert (await native.get(ROUTE, headers=reader)).status_code == 404
            assert (await native.get(ROUTE)).status_code == 401
            assert (await native.get(ROUTE, headers=unrelated)).status_code == 403
            activated = await _change(native, editor, first, "activate")
            assert activated.status_code == 200 and activated.json()["active"], activated.text
            assert (await native.get(f"/api/plugins/{PLUGIN}", headers=reader)).json()["releases"][0]["active"]
            _download(await native.get(ROUTE, headers=reader), FIRST)
            _download(await native.get(ROUTE, headers=editor), FIRST)
            assert (await native.get(f"/api/plugins/{PLUGIN}/templates/{PLUGIN}.missing", headers=reader)).status_code == 404
            assert (await native.get(f"/api/plugins/{PLUGIN}/templates/Invalid", headers=reader)).status_code == 422

            invalid = _archive(tmp_path / "invalid", key, "9.0.0", b"not JSON")
            denied = await native.post("/api/plugins/preview", headers=editor, files=_upload(invalid))
            assert denied.status_code == 422 and denied.json()["detail"] == "invalid_bundle"

            updated = _archive(tmp_path / "second", key, "2.0.0", SECOND, manifest_version=3)
            second = await _preview(native, editor, updated)
            assert (await _install(native, editor, updated, second)).status_code == 200
            _download(await native.get(ROUTE, headers=reader), FIRST)
            activated = await _change(native, editor, second, "activate")
            assert activated.status_code == 200 and activated.json()["active"], activated.text
            _download(await native.get(ROUTE, headers=reader), SECOND)
            releases = (await native.get(f"/api/plugins/{PLUGIN}", headers=reader)).json()["releases"]
            assert [(item["manifest"]["version"], item["active"]) for item in releases] == [("2.0.0", True), ("1.0.0", False)]

            # A different valid signature and content for the same plugin/version
            # cannot lend its bytes to the selected registry receipt.
            other = _archive(tmp_path / "conflict", key, "2.0.0", FIRST, manifest_version=3)
            async with committed_database.begin() as writer:
                release_id, stored_archive = (await writer.execute(select(PluginRelease.id, PluginRelease.archive).where(
                    PluginRelease.code == PLUGIN, PluginRelease.version == "2.0.0"))).one()
                assert stored_archive == updated
                await writer.execute(update(PluginRelease).where(PluginRelease.id == release_id).values(archive=other))
            response = await native.get(ROUTE, headers=reader)
            assert response.status_code == 409 and response.json()["detail"] == "invalid_bundle"
            async with committed_database.begin() as writer:
                await writer.execute(update(PluginRelease).where(PluginRelease.id == release_id).values(archive=updated))
            _download(await native.get(ROUTE, headers=reader), SECOND)

            assert (await _change(native, editor, second, "deactivate")).status_code == 200
            assert (await native.get(ROUTE, headers=reader)).status_code == 404  # No fallback to installed v1.
            assert (await _change(native, editor, second, "remove")).status_code == 200
            assert (await native.get(ROUTE, headers=reader)).status_code == 404
            assert (await _change(native, editor, first, "activate")).status_code == 200
            _download(await native.get(ROUTE, headers=reader), FIRST)

            index = json.dumps({"format_version": 1, "sequence": 1, "issued_at": "2021-01-01T00:00:00Z",
                "expires_at": "2021-01-02T00:00:00Z", "releases": [], "revoked": [sha256(original).hexdigest()]}).encode()
            pending = watermark.with_suffix(".pending")
            pending.write_bytes(index_key.sign(index) + index)
            pending.rename(watermark)
            assert (await native.get(ROUTE, headers=reader)).status_code == 404
            assert requested == []
