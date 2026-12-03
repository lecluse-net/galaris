"""A signed release publishes its Service sheet, WASM preview and Data model together."""

from datetime import datetime, timezone
from hashlib import sha256
import json
from pathlib import Path
from uuid import uuid4

from aiohttp import web
from aiohttp.test_utils import TestServer
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
import pytest
from sqlalchemy import select
import yaml

from app.agent.models import Agent, Title
from app.connection.models import Connection, ConnectionParam, ServiceFunctionState
from app.document.models import Document, DocumentAttachment
from app.mcp.models import AgentMcpToken
from app.plugin.models import PluginEvent, PluginRelease
from app.services.models import Service
from core.settings import settings
from core.storage import StoredFile, file_key
from core.util.encryption import encrypt_value
from core.util.token_hash import hash_token
from plugins.sample import package
from tests.native_storage import native_storage_mounts as native_storage_mounts

from .test_native_document_plugin import _NUMERIC_BUILD, _standalone
from .test_native_signed_rest_execution import _mcp
from .test_plugins import _change, _install, _login, _preview, _upload

PLUGIN = "native.mixed-catalogue"
CONVERTER = f"{PLUGIN}.preview"
TEMPLATE = f"{PLUGIN}.template"
PRESET = "synthetic-bundle-sheet"
TEMPLATE_URL = f"/api/plugins/{PLUGIN}/templates/{TEMPLATE}"
LABELS = {"fr": "Coffret synthétique", "en": "Synthetic bundle"}
RAW = b"Mixed bundle preview.\n"


def _signed(root, key, version, module, *, preset=True, sheet_minimum="0.0.0"):
    (root / "backend").mkdir(parents=True)
    (root / "data").mkdir()
    (root / f"backend/{CONVERTER}.wasm").write_bytes(module)
    (root / f"data/{TEMPLATE}.json").write_bytes(_model(version))
    contributions = [
        {"family": "preview_converter", "code": CONVERTER, "label": LABELS, "contract_version": 2,
         "wasm": {"source_extension": f".mix{version[0]}", "max_input_bytes": 1024, "max_output_bytes": 1024}},
        {"family": "data_template", "code": TEMPLATE, "label": LABELS, "contract_version": 1},
    ]
    if preset:
        (root / "services").mkdir()
        sample = Path(package.__file__).with_name("mcp") / "services" / "sample-mcp.yaml"
        sheet = yaml.safe_load(sample.read_text())
        sheet.update(code=PRESET, label=f"Synthetic sheet {version}")
        sheet["mcp_config"].update(url="${connection:url}", auth={"type": "none"})
        sheet["catalog"].update(version=version, minimum_galaris_version=sheet_minimum)
        (root / f"services/{PRESET}.yaml").write_text(yaml.safe_dump(sheet))
        contributions.append({"family": "service_preset", "code": PRESET, "label": LABELS, "contract_version": 1})
    (root / "manifest.json").write_text(json.dumps({
        "format_version": 3, "code": PLUGIN, "version": version,
        "label": LABELS, "description": LABELS, "minimum_galaris_version": "0.0.0",
        "maximum_galaris_version_exclusive": "999.0.0", "contributions": contributions,
    }))
    return package.build(root, key)


def _model(version):
    return json.dumps({"version": version}).encode()


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed WASM admission requires packaged host metadata")
@pytest.mark.asyncio
async def test_standalone_mixed_release_keeps_its_three_contributions_on_rejected_upgrade(
    committed_database, native_storage_mounts, tmp_path,
):
    key, index_key = Ed25519PrivateKey.generate(), Ed25519PrivateKey.generate()
    publisher = key.public_key().public_bytes_raw().hex()
    index_publisher = index_key.public_key().public_bytes_raw()
    guest = Path("/opt/galaris/samples/preview-note.wasm").read_bytes()
    v1 = _signed(tmp_path / "source-first", key, "1.0.0", guest)
    # Valid WASM framing but no preview API, so this cannot replace the active digest.
    invalid = _signed(tmp_path / "source-invalid", key, "2.0.0", b"\x00asm\x01\x00\x00\x00")
    v3 = _signed(tmp_path / "source-next", key, "3.0.0", guest)
    without_sheet = _signed(tmp_path / "source-incomplete", key, "4.0.0", guest, preset=False)
    incompatible_sheet = _signed(tmp_path / "source-incompatible", key, "5.0.0", guest, sheet_minimum="999.0.0")
    mirror = tmp_path / "mirror"
    mirror.mkdir()
    (mirror / "mixed.zip").write_bytes(v1)
    offline = {"PLUGIN_CATALOG_DIRECTORY": str(mirror), "PLUGIN_CATALOG_REMOTE_URL": "",
               "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": ""}

    async def sheet(client, headers):
        response = await client.get("/api/services/catalog", headers=headers)
        assert response.status_code == 200, response.text
        entries = [item["definition"] for item in response.json()["entries"] if item["definition"]["code"] == PRESET]
        assert len(entries) <= 1
        return entries[0] if entries else None

    async with _standalone(settings.POSTGRES_DB, publisher, environment=offline) as native:
        installer = await _login(native, "PLUGIN_EDIT")
        # A true signed artifact is published through the normal local mirror.
        catalogue = await native.get("/api/plugins/catalog", headers=installer)
        assert catalogue.status_code == 200, catalogue.text
        [entry] = [row for row in catalogue.json() if row["digest"] == sha256(v1).hexdigest()]
        assert entry["compatibility"] == "supported", entry
        blob = await native.get(f"/api/plugins/catalog/{entry['digest']}", headers=installer)
        assert blob.status_code == 200 and blob.content == v1
        owner = await _login(native, "PLUGIN_ACCESS", "DOCUMENT_ACCESS", "SERVICE_ACCESS", "SERVICE_EDIT")
        actor_id = (await native.get("/api/auth/me", headers=owner)).json()["id"]
        document, old_attachment, new_attachment = uuid4(), uuid4(), uuid4()
        files = [(old_attachment, "record.mix1"), (new_attachment, "record.mix3")]
        created_at = datetime.now(timezone.utc).isoformat()
        metadata = {"document_attachments": [
            {"id": str(identifier), "name": name, "media_type": "application/octet-stream",
             "size_bytes": len(RAW), "created_at": created_at} for identifier, name in files
        ]}
        async with committed_database.begin() as writer:
            body = "<p>Synthetic mixed release.</p>"
            writer.add(Document(id=document, owner_user_id=actor_id, title="Synthetic mixed release",
                                provider_code="native", resource_id=str(document), content=body,
                                content_hash=sha256(body.encode()).hexdigest(), size_bytes=len(body), metadata_=metadata))
            await writer.flush()
            for identifier, name in files:
                storage_key = file_key(identifier)
                path = native_storage_mounts.managed / storage_key
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(RAW)
                writer.add(StoredFile(id=identifier, name=name, media_type="application/octet-stream",
                                      size_bytes=len(RAW), sha256=sha256(RAW).hexdigest(), backend="disk",
                                      storage_key=storage_key))
                writer.add(DocumentAttachment(id=identifier, document_id=document, active=True))
        attachments = [f"/api/documents/{document}/attachments/{identifier}" for identifier, _ in files]

        async def see(client, version, *, old=RAW, new=RAW):
            template = await client.get(TEMPLATE_URL, headers=owner)
            if version is None:
                assert template.status_code == 404, template.text
                assert await sheet(client, owner) is None
            else:
                assert template.status_code == 200 and template.content == _model(version), template.text
                assert template.headers["content-type"] == "application/json"
                definition = await sheet(client, owner)
                assert definition is not None
                assert definition["catalog"]["plugin_code"] == PLUGIN
                assert definition["catalog"]["plugin_version"] == version
                assert definition["label"] == f"Synthetic sheet {version}"
            for path, contents in zip(attachments, (old, new), strict=True):
                preview = await client.get(path, headers=owner, params={"preview": True})
                assert preview.status_code == 200 and preview.content == contents, preview.text

        async def install(blob):
            receipt = await _preview(native, installer, blob)
            assert receipt["compatibility"] == "supported" and receipt["digest"] == sha256(blob).hexdigest()
            installed = await _install(native, installer, blob, receipt)
            assert installed.status_code == 200 and installed.json()["installed"] and not installed.json()["active"]
            return receipt

        first = await install(blob.content)
        await see(native, None)
        activated = await _change(native, installer, first, "activate")
        assert activated.status_code == 200 and activated.json()["active"], activated.text
        await see(native, "1.0.0", old=RAW.upper())

        rejected = await native.post("/api/plugins/preview", headers=installer, files=_upload(incompatible_sheet))
        assert (rejected.status_code, rejected.json()) == (422, {"detail": "invalid_bundle"})

        broken = await install(invalid)
        refused = await _change(native, installer, broken, "activate")
        assert (refused.status_code, refused.json()) == (409, {"detail": "activation_error"})
        await see(native, "1.0.0", old=RAW.upper())
        async with committed_database() as reader:
            event = await reader.scalar(select(PluginEvent.operation).join(PluginRelease).where(
                PluginRelease.code == PLUGIN, PluginRelease.version == "2.0.0",
            ).order_by(PluginEvent.id.desc()))
            assert event == "activation_error"

        incomplete = await install(without_sheet)
        refused = await _change(native, installer, incomplete, "activate")
        assert (refused.status_code, refused.json()) == (422, {"detail": "invalid_bundle"})
        await see(native, "1.0.0", old=RAW.upper())

        replacement = await install(v3)
        activated = await _change(native, installer, replacement, "activate")
        assert activated.status_code == 200 and activated.json()["active"], activated.text
        await see(native, "3.0.0", new=RAW.upper())
        async with _standalone(settings.POSTGRES_DB, publisher, approved=False, environment=offline) as restricted:
            await see(restricted, None)
            detail = await restricted.get(f"/api/plugins/{PLUGIN}", headers=owner)
            [selected] = [row for row in detail.json()["releases"] if row["selected"]]
            assert selected["digest"] == replacement["digest"] and not selected["active"]
            assert selected["compatibility"] == "native_publisher_required"

        active_sheet = await sheet(native, owner)
        assert active_sheet is not None
        async with committed_database() as reader:
            assert await reader.scalar(select(Service.id).where(Service.code == PRESET)) is None
        local = {**active_sheet, "code": f"{PRESET}-local", "label": "Local copy"}
        copied = await native.post("/api/services", headers=owner, json=local)
        assert copied.status_code == 201, copied.text
        copied_id = copied.json()["id"]
        assert copied.json()["catalog"] == active_sheet["catalog"]

    # Restore a previously accepted watermark at startup, without an origin call.
    # Its expiry prevents downloads, but does not clear a recorded revocation.
    origin = "https://127.0.0.1:1/plugins/"
    index = json.dumps({
        "format_version": 1, "sequence": 1, "issued_at": "2021-01-01T00:00:00Z",
        "expires_at": "2021-01-02T00:00:00Z", "releases": [], "revoked": [replacement["digest"]],
    }).encode()
    cache = mirror / ".remote"
    cache.mkdir()
    (cache / sha256(origin.encode() + index_publisher).hexdigest()).write_bytes(index_key.sign(index) + index)
    revoked_environment = {**offline, "PLUGIN_CATALOG_REMOTE_URL": origin,
                           "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": index_publisher.hex()}
    calls = []

    async def upstream(request):
        frame = await request.json() if request.method == "POST" else {}
        method = frame.get("method")
        if request.method == "DELETE" or method == "notifications/initialized":
            return web.Response(status=204)
        response = {"jsonrpc": "2.0", "id": frame.get("id")}
        if method == "server/discover":
            return web.json_response({**response, "error": {"code": -32601, "message": "Use MCP tools"}})
        if method == "initialize":
            return web.json_response({**response, "result": {
                "protocolVersion": "2025-11-25", "capabilities": {"tools": {}},
                "serverInfo": {"name": "Synthetic mixed-bundle source", "version": "1.0.0"},
            }}, headers={"Mcp-Session-Id": "synthetic-mix"})
        if method == "tools/list":
            return web.json_response({**response, "result": {"tools": [{
                "name": "read_record", "description": "Read the synthetic record.",
                "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
                "annotations": {"readOnlyHint": True},
            }]}})
        assert method == "tools/call" and frame["params"]["name"] == "read_record"
        calls.append(method)
        return web.json_response({**response, "result": {
            "content": [{"type": "text", "text": "Synthetic local record"}],
            "structuredContent": {"record": "local"}, "isError": False,
        }})

    provider = web.Application()
    provider.router.add_route("*", "/records", upstream)
    async with TestServer(provider) as endpoint, _standalone(
        settings.POSTGRES_DB, publisher, environment=revoked_environment,
    ) as restarted:
        await see(restarted, None)
        detail = await restarted.get(f"/api/plugins/{PLUGIN}", headers=owner)
        [revoked] = [item for item in detail.json()["releases"] if item["digest"] == replacement["digest"]]
        assert revoked["compatibility"] == "revoked" and not revoked["active"] and not revoked["selected"]
        stale = await restarted.post("/api/services", headers=owner, json={**local, "code": f"{PRESET}-stale"})
        assert (stale.status_code, stale.json()) == (409, {"detail": "inactive_service_preset"})
        token = "mcp_synthetic_mixed_bundle_actor"
        async with committed_database.begin() as writer:
            saved = await writer.get(Service, copied_id)
            assert saved is not None and saved.catalog == active_sheet["catalog"] and saved.code == local["code"]
            title = Title(label="Synthetic mixed bundle actor", gender="X")
            writer.add(title)
            await writer.flush()
            actor = Agent(code="synthetic-mixed-bundle-actor", first_name="Synthetic", last_name="Bundle",
                          title_id=title.id, user_id=actor_id, agent_driver="internal")
            writer.add(actor)
            await writer.flush()
            writer.add(AgentMcpToken(agent_id=actor.id, token_encrypted=encrypt_value(token), token_hash=hash_token(token)))
            writer.add(ServiceFunctionState(service_id=copied_id, function_name="read_record", state="enabled", enabled=True))
            connection = Connection(service_id=copied_id, agent_id=actor.id, active=True)
            writer.add(connection)
            await writer.flush()
            writer.add(ConnectionParam(connection_id=connection.id, param_name="url",
                                       param_value=str(endpoint.make_url("/records"))))
        async with _mcp(restarted, "synthetic-mixed-bundle-actor", token) as client:
            [published] = await client.list_tools()
            assert published.name == f"{local['code']}_read_record"
            result = await client.call_tool(published.name, {}, raise_on_error=False)
            assert not result.is_error and result.structured_content == {"record": "local"}
        assert calls == ["tools/call"]
        removed = await _change(restarted, installer, replacement, "remove")
        assert removed.status_code == 200 and not removed.json()["installed"], removed.text
        await see(restarted, None)
