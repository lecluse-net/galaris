"""Project a selected signed provider without running or contacting it."""

from hashlib import sha256
import json

from aiohttp import web
from aiohttp.test_utils import TestServer
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
import pytest
from sqlalchemy import select, update
from sqlalchemy.orm import undefer

from app.llm.provider_models import LLMProvider
from app.plugin.models import PluginRelease
from core.settings import settings
from core.util.encryption import encrypt_value
from plugins.sample.package import build

from .test_native_document_plugin import _NUMERIC_BUILD, _standalone
from .test_plugins import _change, _install, _login, _preview, _upload, client as client


pytestmark = [
    pytest.mark.asyncio,
    pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed provider qualification requires packaged host metadata"),
]
PLUGIN = "native.fixture-provider"
OPTIONAL = f"{PLUGIN}.second"
REQUIRED = f"{PLUGIN}.first"
CATALOGUE = "/api/llm-providers/catalog"
SECRET = "synthetic-provider-ciphertext-witness"


def _bundle(source, key, version, endpoint, *, plugin=PLUGIN):
    (source / "backend").mkdir(parents=True)
    plugin_label = {"en": "Synthetic signed provider", "fr": "Fournisseur signé synthétique"}
    contributions = []
    definitions = [(OPTIONAL, "optional_api_key", "Optional"), (REQUIRED, "api_key", "Required")]
    if plugin != PLUGIN:
        definitions = [(plugin, "api_key", "Conflicting")]
    for code, auth, label in definitions:
        contributions.append({"family": "llm_provider", "code": code, "contract_version": 2,
                              "label": {"en": f"Synthetic {label}", "fr": f"Profil {label}"}})
        (source / "backend" / f"{code}.json").write_text(json.dumps({
            "base_url": endpoint, "auth_type": auth, "protocol": "chat_completions",
        }))
    (source / "manifest.json").write_text(json.dumps({
        "format_version": 3, "code": plugin, "version": version,
        "label": plugin_label, "description": plugin_label,
        "minimum_galaris_version": "0.0.0", "maximum_galaris_version_exclusive": "999.0.0",
        "contributions": contributions,
    }))
    return build(source, key)


async def _catalogue(client, headers):
    response = await client.get(CATALOGUE, headers=headers)
    assert response.status_code == 200, response.text
    result = response.json()
    assert result["active_user_count"] == len(result["users"])
    assert SECRET not in response.text
    return result


def _signed(result):
    return [item for item in result["items"] if item["code"] in (OPTIONAL, REQUIRED)]


async def test_native_signed_provider_catalogue_matches_fastapi_for_an_existing_release(client, monkeypatch, tmp_path):
    from app.llm import provider_catalog
    from app.plugin import runtime
    import plugin_composition

    key = Ed25519PrivateKey.generate()
    trusted = key.public_key().public_bytes_raw().hex()
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", {"native": trusted})
    monkeypatch.setattr(settings, "PLUGIN_EXECUTABLE_PUBLISHERS", ["native"])
    monkeypatch.setattr(settings, "PLUGIN_CATALOG_REMOTE_URL", "")
    monkeypatch.setattr(settings, "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY", "")
    monkeypatch.setattr(runtime, "_active", {})
    monkeypatch.setattr(provider_catalog, "_plugin_providers", {})
    monkeypatch.setattr(plugin_composition, "_loaded", {})
    editor = await _login(client, "PLUGIN_EDIT", "LLM_PROVIDER_ACCESS")

    archive = _bundle(tmp_path / "oracle", key, "1.0.0", "https://synthetic-provider.invalid/v1")
    receipt = await _preview(client, editor, archive)
    assert receipt["compatibility"] == "supported"
    assert (await _install(client, editor, archive, receipt)).status_code == 200
    activated = await _change(client, editor, receipt, "activate")
    assert activated.status_code == 200 and activated.json()["active"], activated.text
    expected = await _catalogue(client, editor)
    assert [item["code"] for item in _signed(expected)] == [OPTIONAL, REQUIRED]

    async with _standalone(settings.POSTGRES_DB, trusted, environment={
        "PLUGIN_CATALOG_REMOTE_URL": "", "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": "",
    }) as native:
        actual = await _catalogue(native, editor)
        assert _signed(actual) == _signed(expected)
        assert [item["key"] for item in actual["items"]] == [item["key"] for item in expected["items"]]
        assert actual["users"] == expected["users"]


async def test_native_signed_provider_install_activate_replace_withdraw_and_revoke(committed_database, tmp_path):
    key, index_key = Ed25519PrivateKey.generate(), Ed25519PrivateKey.generate()
    trusted = key.public_key().public_bytes_raw().hex()
    index_public = index_key.public_key().public_bytes_raw()
    catalogue = tmp_path / "catalogue"
    cache = catalogue / ".remote"
    cache.mkdir(parents=True)
    attempted = []

    async def inert(request):
        attempted.append(request.path)
        return web.Response(status=418)

    mock = web.Application()
    mock.router.add_route("*", "/{path:.*}", inert)
    async with TestServer(mock) as upstream:
        origin = str(upstream.make_url("/index/").with_scheme("https"))
        watermark = cache / sha256(origin.encode() + index_public).hexdigest()
        environment = {"PLUGIN_CATALOG_DIRECTORY": str(catalogue), "PLUGIN_CATALOG_REMOTE_URL": origin,
                       "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": index_public.hex()}
        endpoint = str(upstream.make_url("/first/v1"))
        original = _bundle(tmp_path / "first", key, "1.0.0", endpoint)

        async with _standalone(settings.POSTGRES_DB, trusted, approved=False, environment=environment) as native:
            editor = await _login(native, "PLUGIN_EDIT")
            unapproved = await _preview(native, editor, original)
            assert unapproved["compatibility"] == "native_publisher_required"
            denied = await _install(native, editor, original, unapproved)
            assert denied.status_code == 409 and denied.json()["detail"] == "native_publisher_required"

        async with _standalone(settings.POSTGRES_DB, trusted, environment=environment) as native:
            reader = await _login(native, "LLM_PROVIDER_ACCESS")
            native.cookies.clear()
            assert (await native.get(CATALOGUE)).status_code == 401
            assert (await native.get(CATALOGUE, headers=editor)).status_code == 403
            assert _signed(await _catalogue(native, reader)) == []
            assert (await native.post("/api/plugins/preview", headers=reader, files=_upload(original))).status_code == 403
            first = await _preview(native, editor, original)
            assert first["compatibility"] == "supported" and first["digest"] == sha256(original).hexdigest()
            installed = await _install(native, editor, original, first)
            assert installed.status_code == 200 and not installed.json()["active"], installed.text
            assert _signed(await _catalogue(native, reader)) == []
            activated = await _change(native, editor, first, "activate")
            assert activated.status_code == 200 and activated.json()["active"], activated.text
            initial = _signed(await _catalogue(native, reader))
            assert [(item["code"], item["auth_type"], item["api_key_required"]) for item in initial] == [
                (OPTIONAL, "optional_api_key", False), (REQUIRED, "api_key", True),
            ]
            assert all(item["default_base_url"] == endpoint and item["connection"] is None for item in initial)

            other_archive = _bundle(tmp_path / "other-bytes", key, "1.0.0", str(upstream.make_url("/other/v1")))
            async with committed_database.begin() as writer:
                await writer.execute(update(PluginRelease).where(PluginRelease.digest == first["digest"])
                                     .values(archive=other_archive))
            assert _signed(await _catalogue(native, reader)) == []
            async with committed_database.begin() as writer:
                await writer.execute(update(PluginRelease).where(PluginRelease.digest == first["digest"])
                                     .values(archive=original))
            assert _signed(await _catalogue(native, reader)) == initial

            collision = _bundle(tmp_path / "collision", key, "1.0.0", endpoint, plugin=REQUIRED)
            colliding = await _preview(native, editor, collision)
            assert (await _install(native, editor, collision, colliding)).status_code == 200
            conflict = await _change(native, editor, colliding, "activate")
            assert conflict.status_code == 409 and conflict.json() == {"detail": "activation_error"}, conflict.text
            assert _signed(await _catalogue(native, reader)) == initial

            invalid = _bundle(tmp_path / "invalid", key, "2.0.0", endpoint + "?secret=" + SECRET)
            bad = await _preview(native, editor, invalid)
            assert (await _install(native, editor, invalid, bad)).status_code == 200
            failed = await _change(native, editor, bad, "activate")
            assert failed.status_code == 409 and failed.json() == {"detail": "activation_error"}, failed.text
            assert _signed(await _catalogue(native, reader)) == initial

            async with committed_database.begin() as writer:
                connection = LLMProvider(name="Synthetic retained connection", catalog_code=REQUIRED,
                                         provider_type="openai_compatible", base_url=endpoint,
                                         api_key=encrypt_value(SECRET), configuration={}, is_active=True)
                writer.add(connection)
                await writer.flush()
                connection_id, encrypted = connection.id, connection.api_key
            updated_endpoint = str(upstream.make_url("/replacement/v1"))
            updated = _bundle(tmp_path / "updated", key, "3.0.0", updated_endpoint)
            second = await _preview(native, editor, updated)
            assert (await _install(native, editor, updated, second)).status_code == 200
            assert (await _change(native, editor, second, "activate")).json()["active"]
            optional, required = _signed(await _catalogue(native, reader))
            assert optional["default_base_url"] == required["default_base_url"] == updated_endpoint
            assert required["connection"]["id"] == connection_id and required["connection"]["api_key_configured"]
            assert "api_key" not in required["connection"] and "management_api_key" not in required["connection"]
            assert (await _install(native, editor, updated, second)).json()["active"]
            assert (await _change(native, editor, second, "deactivate")).status_code == 200
            assert (await _change(native, editor, second, "remove")).status_code == 200
            assert _signed(await _catalogue(native, reader)) == []
            assert (await _change(native, editor, first, "activate")).json()["active"]

            index = json.dumps({"format_version": 1, "sequence": 1, "issued_at": "2021-01-01T00:00:00Z",
                "expires_at": "2021-01-02T00:00:00Z", "releases": [], "revoked": [first["digest"]]}).encode()
            pending = watermark.with_suffix(".pending")
            pending.write_bytes(index_key.sign(index) + index)
            pending.rename(watermark)
            assert _signed(await _catalogue(native, reader)) == []
            blocked = await _change(native, editor, first, "activate")
            assert blocked.status_code == 409 and blocked.json() == {"detail": "revoked"}, blocked.text
            async with committed_database.begin() as writer:
                retained = await writer.scalar(select(PluginRelease.archive).where(PluginRelease.digest == first["digest"]))
                assert retained == original
            assert (await _change(native, editor, first, "deactivate")).status_code == 200
            assert (await _change(native, editor, first, "remove")).status_code == 200
            assert _signed(await _catalogue(native, reader)) == []

        async with committed_database.begin() as writer:
            connection = await writer.get(LLMProvider, connection_id)
            assert connection is not None and connection.deleted_at is None and connection.api_key == encrypted
            releases = {release.version: release for release in await writer.scalars(select(PluginRelease)
                .options(undefer(PluginRelease.archive)).where(PluginRelease.code == PLUGIN))}
            assert not releases["1.0.0"].installed and not releases["3.0.0"].installed
            assert not releases["1.0.0"].active and not releases["3.0.0"].active
            assert releases["1.0.0"].archive is None and releases["3.0.0"].archive is None
            assert releases["1.0.0"].digest == first["digest"] and releases["3.0.0"].digest == second["digest"]
        assert attempted == []
