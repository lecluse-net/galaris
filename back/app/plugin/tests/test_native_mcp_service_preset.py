"""A signed MCP sheet is inert until an editor explicitly saves a local Service."""

import asyncio
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
from zipfile import ZipFile

from aiohttp import web
from aiohttp.test_utils import TestServer
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
import pytest
from sqlalchemy import select
import yaml

from app.connection.models import Connection
from app.plugin.contracts import PluginDetail
from app.plugin.models import PluginEvent, PluginRelease
from app.services.models import Service
from app.services.schemas import ServiceCreate, ServicePublic
from app.services.service_catalog import ServiceCatalog
from core.authorize.models import Assignment, Privilege, Role
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password
from plugins.sample import __file__ as samples_package
from plugins.sample.package import build

from .test_native_document_plugin import _NUMERIC_BUILD, _standalone


def _archive(root, key, plugin, definition):
    (root / "services").mkdir(parents=True)
    labels = {"en": "Synthetic MCP sheet", "fr": "Fiche MCP synthétique"}
    (root / "manifest.json").write_text(json.dumps({
        "format_version": 1, "code": plugin, "version": "1.0.0",
        "label": labels, "description": labels,
        "minimum_galaris_version": "0.0.0", "maximum_galaris_version_exclusive": "999.0.0",
        "contributions": [{"family": "service_preset", "code": definition["code"], "label": labels,
                           "contract_version": 1}],
    }))
    (root / "services" / f"{definition['code']}.yaml").write_text(json.dumps(definition, ensure_ascii=False))
    return build(root, key)


def _tamper_asset(blob):
    result = BytesIO()
    with ZipFile(BytesIO(blob)) as original, ZipFile(result, "w") as changed:
        for member in original.namelist():
            content = original.read(member)
            changed.writestr(member, content + b"\n" if member.startswith("services/") else content)
    return result.getvalue()


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed MCP qualification requires packaged host metadata")
@pytest.mark.asyncio
@pytest.mark.parametrize("transport,withdraw", [("http", "deactivate"), ("sse", "revoke")])
async def test_standalone_signed_mcp_sheet_validates_and_preserves_an_explicit_copy(
        committed_database, tmp_path, transport, withdraw):
    plugin, preset_code = f"native.mcp-{transport}", f"synthetic-mcp-{transport}"
    new_code = f"{preset_code}-local"
    key, index_key = Ed25519PrivateKey.generate(), Ed25519PrivateKey.generate()
    public_key = key.public_key().public_bytes_raw().hex()
    public_index = index_key.public_key().public_bytes_raw()
    origin = "https://publisher.example.invalid/mcp-fixture/"
    catalogue = tmp_path / "catalogue"
    cache = catalogue / ".remote"
    cache.mkdir(parents=True)
    watermark = cache / sha256(origin.encode() + public_index).hexdigest()
    environment = {
        "PLUGIN_CATALOG_DIRECTORY": str(catalogue), "PLUGIN_CATALOG_REMOTE_URL": origin,
        "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": public_index.hex(),
    }
    password = "Synthetic-mcp-service-password-18"
    calls = []

    async def inert(request):
        calls.append(request.path)
        return web.Response(status=418)

    provider = web.Application()
    provider.router.add_route("*", "/{path:.*}", inert)
    async with committed_database.begin() as writer:
        for actor, right in (("plugin", "PLUGIN_EDIT"), ("editor", "SERVICE_EDIT"), ("reader", "SERVICE_ACCESS")):
            privilege = await writer.scalar(select(Privilege).where(Privilege.code == right))
            assert privilege is not None
            role = Role(code=f"signed-mcp-fixture-{actor}", privileges=[privilege])
            user = User(email=f"signed-mcp-fixture-{actor}@example.com", hashed_password=encrypt_password(password),
                        is_active=True)
            writer.add_all([role, user])
            await writer.flush()
            writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))

    async def login(client, actor):
        result = await client.post("/api/auth/login-json", json={
            "email": f"signed-mcp-fixture-{actor}@example.com", "password": password,
        })
        assert result.status_code == 200, result.text
        return {"Authorization": f"Bearer {result.json()['access_token']}"}

    async with TestServer(provider) as endpoint:
        # Reuse the shipped Sample format, not a fully populated Rust DTO.
        source = Path(samples_package).with_name("mcp") / "services" / "sample-mcp.yaml"
        definition = yaml.safe_load(source.read_text())
        definition.update(code=preset_code, capabilities=[f"{transport}.mcp"])
        definition["mcp_config"]["type"] = transport
        definition["connection_schema"]["params"]["url"]["default"] = str(endpoint.make_url("/mcp"))
        if transport == "sse":
            definition["mcp_config"].update(url="${connection:url}", auth={"type": "bearer", "param": "token"})
            definition["connection_schema"]["params"]["token"] = {"type": "password", "label": "Token"}
        signed = _archive(tmp_path / "signed", key, plugin, definition)
        different = _archive(tmp_path / "different", key, plugin, {**definition, "label": "Conflicting signed label"})
        wrong_key = _archive(tmp_path / "wrong-key", Ed25519PrivateKey.generate(), plugin, definition)
        untrusted = _archive(tmp_path / "untrusted", Ed25519PrivateKey.generate(), f"unknown.mcp-{transport}", definition)
        literal_config = {**definition["mcp_config"], "auth": {"type": "bearer", "token_static": "synthetic-secret"}}
        literal = _archive(tmp_path / "literal", key, plugin, {**definition, "mcp_config": literal_config})
        stdio = _archive(tmp_path / "stdio", key, plugin, {**definition, "capabilities": ["stdio.mcp"],
            "mcp_config": {"type": "stdio", "command": "never-executed"}})
        expected = ServiceCreate.model_validate({**definition, "catalog": {
            **definition["catalog"], "plugin_code": plugin, "plugin_version": "1.0.0",
        }})

        async with _standalone(settings.POSTGRES_DB, public_key, approved=False, environment=environment) as native:
            installer, editor, viewer = await asyncio.gather(*(login(native, actor) for actor in ("plugin", "editor", "reader")))
            preview_path, install_path, listing, local = "/api/plugins/preview", "/api/plugins/install", "/api/services/catalog", "/api/services"

            def upload(blob):
                return {"file": ("synthetic-mcp.zip", blob, "application/zip")}

            async def catalogue_entries():
                response = await native.get(listing, headers=viewer)
                assert response.status_code == 200, response.text
                return [row for row in ServiceCatalog.model_validate(response.json()).entries if row.definition.code == preset_code]

            async def preview(blob):
                report = await native.post(preview_path, headers=installer, files=upload(blob))
                assert report.status_code == 200 and report.json()["compatibility"] == "supported", report.text
                return {name: report.json()[name] for name in ("digest", "host_identity")}

            async def install(blob):
                return await native.post(install_path, headers=installer, files=upload(blob), data=await preview(blob))

            async def change(operation):
                return await native.post(f"/api/plugins/{plugin}/1.0.0/{operation}", headers=installer,
                    json={"host_identity": host_identity})

            assert (await native.get(listing)).status_code == 401
            assert (await native.get(listing, headers=installer)).status_code == 403
            assert (await native.post(preview_path, headers=editor, files=upload(signed))).status_code == 403
            for bundle, detail in [(_tamper_asset(signed), "invalid_signature"), (wrong_key, "invalid_signature"),
                    (untrusted, "untrusted_publisher"), (literal, "invalid_bundle"), (stdio, "invalid_bundle")]:
                denied = await native.post(preview_path, headers=installer, files=upload(bundle))
                assert (denied.status_code, denied.json()) == (422, {"detail": detail})

            installed = await install(signed)
            assert installed.status_code == 200 and installed.json()["installed"] and not installed.json()["active"]
            host_identity = installed.json()["host_identity"]
            assert (await install(signed)).json() == installed.json()
            collision = await install(different)
            assert (collision.status_code, collision.json()) == (409, {"detail": "version_conflict"})
            assert not await catalogue_entries()
            pending = expected.model_dump(mode="json")
            inactive = await native.post(local, headers=editor, json=pending)
            assert (inactive.status_code, inactive.json()) == (409, {"detail": "inactive_service_preset"})

            activated = await change("activate")
            assert activated.status_code == 200 and activated.json()["active"], activated.text
            assert (await change("activate")).json() == activated.json()
            [entry] = await catalogue_entries()
            assert entry.compatible and entry.definition == expected
            async with committed_database() as reader:
                assert await reader.scalar(select(Service).where(Service.code.in_([preset_code, new_code]))) is None
            assert calls == []

            copied = {**pending, "code": new_code, "label": "Edited local Service label"}
            for denied_headers in (installer, viewer):
                assert (await native.post(local, headers=denied_headers, json=copied)).status_code == 403
            forged = {**copied, "catalog": {**copied["catalog"], "plugin_version": "2.0.0"}}
            assert (await native.post(local, headers=editor, json=forged)).status_code == 409
            with_literal = {**copied, "mcp_config": {**copied["mcp_config"], "auth": literal_config["auth"]}}
            assert (await native.post(local, headers=editor, json=with_literal)).status_code == 422
            response = await native.post(local, headers=editor, json=copied)
            assert response.status_code == 201, response.text
            saved = ServicePublic.model_validate(response.json())
            assert saved.catalog == expected.catalog and saved.code == new_code and saved.label == copied["label"]
            assert saved.has_mcp and not saved.has_api and saved.has_function_permissions
            assert saved.capabilities == [f"{transport}.mcp"] and saved.mcp_config.type == transport
            assert "token_static" not in response.json()["mcp_config"]["auth"]
            assert saved.mcp_config.auth.token_static_configured is False
            if transport == "sse":
                assert saved.global_params["token"].secret and not saved.global_params["token"].configured
            assert (await native.post(local, headers=editor, json=copied)).status_code == 409

            if withdraw == "deactivate":
                assert (await change("deactivate")).status_code == 200
            else:
                index = json.dumps({"format_version": 1, "sequence": 1, "issued_at": "2021-01-01T00:00:00Z",
                    "expires_at": "2021-01-02T00:00:00Z", "releases": [], "revoked": [sha256(signed).hexdigest()]}).encode()
                watermark.write_bytes(index_key.sign(index) + index)
            assert not await catalogue_entries()
            stale = {**copied, "code": f"{preset_code}-stale"}
            assert (await native.post(local, headers=editor, json=stale)).status_code == 409
            if withdraw == "deactivate":
                removed = await change("remove")
                assert removed.status_code == 200 and not removed.json()["installed"]
        if withdraw == "revoke":
            async with _standalone(settings.POSTGRES_DB, public_key, approved=False, environment=environment) as native:
                installer = await login(native, "plugin")
                detail = await native.get(f"/api/plugins/{plugin}", headers=installer)
                [release] = PluginDetail.model_validate(detail.json()).releases
                assert release.compatibility == "revoked" and not release.active and not release.selected
                removed = await native.post(f"/api/plugins/{plugin}/1.0.0/remove", headers=installer,
                    json={"host_identity": release.host_identity})
                assert removed.status_code == 200 and not removed.json()["installed"], removed.text
        assert calls == []

    async with committed_database() as reader:
        row = await reader.get(Service, saved.id)
        assert row is not None and row.catalog == expected.catalog.model_dump(mode="json")
        assert row.mcp_config == {**expected.mcp_config.model_dump(mode="json"), "auth_mode_explicit": True}
        assert await reader.scalar(select(Connection).where(Connection.service_id == saved.id)) is None
        assert await reader.scalar(select(Service).where(Service.code == stale["code"])) is None
        release = await reader.scalar(select(PluginRelease).where(PluginRelease.code == plugin))
        assert release is not None and not release.installed and not release.active
        operations = await reader.scalars(select(PluginEvent.operation).where(PluginEvent.release_id == release.id).order_by(PluginEvent.id))
        assert list(operations) == ["installed", "activated", "revoked" if withdraw == "revoke" else "deactivated", "removed"]
