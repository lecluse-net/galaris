"""Signed plugin receipts, compatibility and Service ownership through the API."""

import asyncio
from base64 import b64encode
import json
from hashlib import sha256
from io import BytesIO
from pathlib import Path
from stat import S_IFLNK
from uuid import uuid4
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
import pytest
import pytest_asyncio
from httpx import ASGITransport, AsyncClient
from sqlalchemy import select, text, update

from core import settings
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core import update_diagnostics
from core.user import UserModel, encrypt_password

from app.plugin.bundles import BundleError, read_bundle
from app.plugin.models import PluginEvent, PluginRelease
from app.memory.tests.conftest import memory_storage as memory_storage


@pytest.fixture(autouse=True)
def diagnostic_directory(monkeypatch, tmp_path):
    root = tmp_path / "update-diagnostics"
    monkeypatch.setattr(update_diagnostics, "DIAGNOSTIC_ROOT", root)
    return root


@pytest_asyncio.fixture
async def client(committed_database, monkeypatch):
    from core.database import middleware
    from main import app

    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    async with AsyncClient(transport=ASGITransport(app=app), base_url="http://localhost") as client:
        yield client


@pytest.fixture
def bundle_factory(monkeypatch):
    key = Ed25519PrivateKey.generate()
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", {
        "example": key.public_key().public_bytes_raw().hex(),
    })
    monkeypatch.setattr(type(settings), "APP_VERSION", "0.2.0")
    monkeypatch.setattr(type(settings), "APP_BUILD_REVISION", "a" * 40)

    def create(version="1.0.0", *, tampered=False, extra_file=None, code="synthetic-preset", changes=None,
               preset_changes=None, preset_source=None):
        names = {"fr": "Service de test", "en": "Synthetic preset"}
        preset = preset_source if preset_source is not None else json.dumps({
            "code": code, "label": names["en"], "catalog": {"version": version},
            "capabilities": ["rest.api"], "rest_config": {"base_url": "https://service.example.test"},
            **(preset_changes or {}),
        }).encode()
        declaration = {
            "format_version": 1, "code": "example.studio", "version": version,
            "label": {"en": "Synthetic studio", "fr": "Studio de test"},
            "description": {"en": "A synthetic bundle", "fr": "Une archive de test"},
            "minimum_galaris_version": "0.1.0", "maximum_galaris_version_exclusive": "0.3.0",
            "contributions": [{
                "family": "service_preset", "code": code, "label": names,
                "contract_version": 1, "sha256": sha256(preset).hexdigest(),
            }],
        }
        manifest = json.dumps({**declaration, **(changes or {})}).encode()
        destination = BytesIO()
        with ZipFile(destination, "w") as archive:
            archive.writestr("manifest.json", manifest)
            archive.writestr("manifest.sig", key.sign(manifest))
            archive.writestr(f"services/{code}.yaml", preset + b" " if tampered else preset)
            if extra_file:
                archive.writestr(extra_file, "synthetic")
        return destination.getvalue()

    return create


async def _login(client, *privileges):
    suffix = uuid4().hex
    email = f"plugins-{suffix}@example.com"
    password = "synthetic-plugin-test-password"
    async with get_db_session() as db:
        granted = (await db.scalars(select(Privilege).where(Privilege.code.in_(privileges)))).all()
        role = Role(code=f"plugin-{suffix}", privileges=list(granted))
        user = UserModel(email=email, hashed_password=encrypt_password(password), is_active=True)
        db.add_all([role, user])
        await db.flush()
        db.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
    client.cookies.clear()
    response = await client.post("/api/auth/login-json", json={"email": email, "password": password})
    assert response.status_code == 200, response.text
    return {"Authorization": f"Bearer {response.json()['access_token']}"}


def _upload(archive):
    return {"file": ("synthetic.zip", archive, "application/zip")}


async def _preview(client, headers, archive):
    report = await client.post("/api/plugins/preview", headers=headers, files=_upload(archive))
    assert report.status_code == 200, report.text
    return report.json()


async def _install(client, headers, archive, report, force=False):
    return await client.post("/api/plugins/install", headers=headers, files=_upload(archive), data={
        "digest": report["digest"], "host_identity": report["host_identity"], "force": str(force),
    })


async def _change(client, headers, report, action):
    manifest = report["manifest"]
    return await client.post(f"/api/plugins/{manifest['code']}/{manifest['version']}/{action}", headers=headers,
                             json={"host_identity": report["host_identity"]})


@pytest.mark.asyncio
async def test_signed_rust_preview_runs_for_an_authorized_attachment_and_can_be_withdrawn(
    client, monkeypatch, tmp_path, memory_storage,
):
    from app.plugin import native_preview, runtime
    from core.preview import conversion
    import plugin_composition
    from plugins.sample.package import build

    monkeypatch.setattr(runtime, "_active", {})
    monkeypatch.setattr(plugin_composition, "_loaded", {})
    monkeypatch.setattr(conversion, "_plugin_converters", {})
    key = Ed25519PrivateKey.generate()
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", {"example": key.public_key().public_bytes_raw().hex()})
    monkeypatch.setattr(settings, "PLUGIN_EXECUTABLE_PUBLISHERS", [])
    monkeypatch.setattr(type(settings), "APP_VERSION", "0.2.0")
    (tmp_path / "backend").mkdir()
    code = "example.wasm-preview"
    label = {"en": "Synthetic Rust preview", "fr": "Aperçu Rust de test"}

    def prepare(version, module):
        (tmp_path / "manifest.json").write_text(json.dumps({
            "format_version": 3, "code": code, "version": version, "label": label, "description": label,
            "minimum_galaris_version": "0.1.0", "maximum_galaris_version_exclusive": "1.0.0",
            "contributions": [{
                "family": "preview_converter", "code": code, "label": label, "contract_version": 2,
                "wasm": {"source_extension": ".rust-note", "max_input_bytes": 16384, "max_output_bytes": 16384},
            }],
        }))
        (tmp_path / "backend" / f"{code}.wasm").write_bytes(module)
        return build(tmp_path, key)

    admin = await _login(client, "PLUGIN_EDIT", "DOCUMENT_EDIT")
    admin["X-Editorial-Profile-Version"] = "1"
    owner = (await client.get("/api/auth/me", headers=admin)).json()["id"]
    created = await client.post("/api/documents", headers=admin, json={
        "title": "Synthetic Rust attachment", "owner_kind": "user", "owner_id": owner,
    })
    assert created.status_code == 201, created.text
    path = f"/api/documents/{created.json()['id']}/attachments"
    source = "Synthetic note, révision 1".encode()
    uploaded = await client.post(path, headers=admin, files={"file": ("sample.rust-note", source, "application/octet-stream")})
    assert uploaded.status_code == 201, uploaded.text
    attachment = f"{path}/{uploaded.json()['id']}"
    preview = f"{attachment}?preview=true"
    assert (await client.get(preview, headers=admin)).content == source

    archive = prepare("1.0.0", Path("/opt/galaris/samples/preview-note.wasm").read_bytes())
    report = await _preview(client, admin, archive)
    assert report["compatibility"] == "native_publisher_required"
    assert (await _install(client, admin, archive, report)).json() == {"detail": "native_publisher_required"}
    monkeypatch.setattr(settings, "PLUGIN_EXECUTABLE_PUBLISHERS", ["example"])
    report = await _preview(client, admin, archive)
    assert report["compatibility"] == "supported"
    assert (await _install(client, admin, archive, report)).status_code == 200
    with monkeypatch.context() as native_only:
        def unexpected_preview_subprocess(*_args, **_kwargs):
            pytest.fail("The registry must qualify preview exports without a host subprocess")

        native_only.setattr(native_preview, "run_core_rule", unexpected_preview_subprocess)
        assert (await _change(client, admin, report, "activate")).status_code == 200

    converted = await client.get(preview, headers=admin)
    assert converted.status_code == 200 and converted.content == source.upper(), converted.text
    assert converted.headers["content-type"] == "text/plain; charset=utf-8"
    assert (await client.get(attachment, headers=admin)).content == source
    another_user = await _login(client, "DOCUMENT_ACCESS")
    assert (await client.get(preview, headers=another_user)).status_code in {403, 404}

    invalid = prepare("2.0.0", b"\x00asm\x01\x00\x00\x00")
    replacement = await _preview(client, admin, invalid)
    assert (await _install(client, admin, invalid, replacement)).status_code == 200
    assert (await _change(client, admin, replacement, "activate")).json() == {"detail": "activation_error"}
    assert (await client.get(preview, headers=admin)).content == source.upper()
    assert (await _change(client, admin, report, "deactivate")).status_code == 200
    assert (await _change(client, admin, report, "remove")).status_code == 200
    assert (await client.get(preview, headers=admin)).content == source


@pytest.mark.asyncio
async def test_signed_native_provider_runs_chat_gateway_outside_development(client, inference_db, monkeypatch, tmp_path):
    from aiohttp import web
    from aiohttp.test_utils import TestServer
    import httpx
    import httpx2

    from app.llm.models import LLMCall
    from app.llm import provider_catalog
    from app.plugin import runtime
    import plugin_composition
    from plugins.sample.package import build

    assert not settings.is_dev
    monkeypatch.setattr(runtime, "_active", {})
    monkeypatch.setattr(plugin_composition, "_loaded", {})
    monkeypatch.setattr(provider_catalog, "_plugin_providers", {})
    key = Ed25519PrivateKey.generate()
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", {"example": key.public_key().public_bytes_raw().hex()})
    monkeypatch.setattr(settings, "PLUGIN_EXECUTABLE_PUBLISHERS", ["example"])
    monkeypatch.setattr(type(settings), "APP_VERSION", "0.2.0")
    (tmp_path / "backend").mkdir()
    code = "example.native-provider"
    label = {"en": "Synthetic provider", "fr": "Fournisseur de test"}
    model = "synthetic-upstream-model"
    model_code = "plugin-rust-chat"
    secret = "synthetic-native-provider-key"

    def prepare(version, endpoint):
        (tmp_path / "manifest.json").write_text(json.dumps({
            "format_version": 3, "code": code, "version": version, "label": label, "description": label,
            "minimum_galaris_version": "0.1.0", "maximum_galaris_version_exclusive": "1.0.0",
            "contributions": [{"family": "llm_provider", "code": code, "label": label, "contract_version": 2}],
        }))
        (tmp_path / "backend" / f"{code}.json").write_text(json.dumps({
            "base_url": endpoint, "auth_type": "api_key", "protocol": "chat_completions",
        }))
        return build(tmp_path, key)

    calls = []

    async def chat(request):
        payload = await request.json()
        calls.append((request.headers.get("Authorization"), payload))
        base = {"id": "synthetic-provider", "created": 1, "model": model}
        usage = {"prompt_tokens": 12, "completion_tokens": 3, "total_tokens": 15}
        message = {"role": "assistant", "content": "Answer from a signed provider."}
        alternative = {"role": "assistant", "content": "Alternative choice."}
        if not payload.get("stream"):
            return web.json_response({
                **base, "object": "chat.completion", "usage": usage,
                "choices": [
                    {"index": 0, "message": message, "finish_reason": "length"},
                    {"index": 1, "message": alternative, "finish_reason": "stop"},
                ],
            })
        chunks = [
            {"choices": [
                {"index": 0, "delta": message, "finish_reason": None},
                {"index": 1, "delta": alternative, "finish_reason": None},
            ]},
            {"choices": [{"index": 0, "delta": {}, "finish_reason": "length"}]},
            {"choices": [{"index": 1, "delta": {}, "finish_reason": "stop"}]},
            {"choices": [], "usage": usage},
        ]
        return web.Response(text="".join(
            "data: " + json.dumps({**base, "object": "chat.completion.chunk", **chunk}) + "\n\n"
            for chunk in chunks
        ) + "data: [DONE]\n\n", content_type="text/event-stream")

    async def models(_request):
        return web.json_response({"data": []})

    upstream = web.Application()
    upstream.router.add_post("/v1/chat/completions", chat)
    upstream.router.add_get("/v1/models", models)
    admin = await _login(client, "PLUGIN_EDIT", "LLM_PROVIDER_EDIT", "LLM_MODEL_EDIT", "LLM_API_ACCESS")
    async with TestServer(upstream) as server:
        endpoint = str(server.make_url("/v1"))
        archive = prepare("1.0.0", endpoint)
        report = await _preview(client, admin, archive)
        assert report["compatibility"] == "supported"
        assert (await _install(client, admin, archive, report)).status_code == 200
        activated = await _change(client, admin, report, "activate")
        assert activated.status_code == 200, activated.text
        connection = await client.put(f"/api/llm-providers/catalog/{code}", headers=admin, json={"api_key": secret})
        assert connection.status_code == 200, connection.text
        created = await client.post("/api/llm-providers/llms", headers=admin, json={
            "llm_provider_id": connection.json()["id"], "code": model_code, "llm_name": model, "label": label["en"],
        })
        assert created.status_code == 201, created.text

        invalid = prepare("2.0.0", endpoint + "?token=archive-secret")
        replacement = await _preview(client, admin, invalid)
        assert (await _install(client, admin, invalid, replacement)).status_code == 200
        assert (await _change(client, admin, replacement, "activate")).json() == {"detail": "activation_error"}

        async def reject_python_http(self, request):
            pytest.fail(f"Python attempted the provider request at {request.url.path}")

        with monkeypatch.context() as native_only:
            native_only.setattr(httpx.AsyncHTTPTransport, "handle_async_request", reject_python_http)
            native_only.setattr(httpx2.AsyncHTTPTransport, "handle_async_request", reject_python_http)
            for stream in (True, False):
                response = await client.post("/api/llm/openai/chat/completions", headers=admin, json={
                    "model": model_code, "n": 2, "stream": stream,
                    "messages": [{"role": "user", "content": "Synthetic request."}],
                })
                assert response.status_code == 200, response.text
                assert "Answer from a signed provider." in response.text
                assert "Alternative choice." in response.text
                if stream:
                    assert response.text.count("data: [DONE]") == 1
                else:
                    assert response.json()["choices"][0]["finish_reason"] == "length"

    assert [(auth, body["model"], body.get("stream", False)) for auth, body in calls] == [
        (f"Bearer {secret}", model, True), (f"Bearer {secret}", model, False),
    ]
    async with get_db_session() as db:
        receipts = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == created.json()["id"]))).all()
    assert len(receipts) == 2
    assert all(receipt.status == "completed" and receipt.input_tokens == 12 for receipt in receipts)
    assert (await _change(client, admin, report, "deactivate")).status_code == 200
    assert (await _change(client, admin, report, "remove")).status_code == 200
    catalog = await client.get("/api/llm-providers/catalog", headers=admin)
    assert catalog.status_code == 200 and all(item["code"] != code for item in catalog.json()["items"])


@pytest.mark.asyncio
async def test_native_registry_releases_abandoned_installs_and_serializes_retries(committed_database, bundle_factory):
    from app.plugin.native_registry import registry_transaction
    from app.plugin.service import host_identity

    content = bundle_factory()
    bundle = read_bundle(content)
    operation = {
        "kind": "install", "code": bundle.manifest.code, "version": bundle.manifest.version,
        "digest": bundle.digest, "signer": bundle.signer, "manifest": bundle.manifest.model_dump_json(),
        "presets": json.dumps([preset.model_dump(mode="json") for preset in bundle.presets]),
        "archive": b64encode(content).decode(), "forced_host": None,
    }

    async def install():
        async with registry_transaction(operation, host_identity()) as transaction:
            await asyncio.sleep(0)
            release = await transaction.commit()
        assert release is not None and release.installed and not release.active
        return release.id

    async with registry_transaction(operation, host_identity()) as abandoned:
        assert abandoned.release is None
    async with get_db_session() as db:
        assert await db.scalar(select(PluginRelease.id)) is None
    async with asyncio.timeout(15):
        first, second = await asyncio.gather(install(), install())
    assert first == second
    async with get_db_session() as db:
        events = (await db.scalars(select(PluginEvent.operation).where(PluginEvent.release_id == first))).all()
        assert events == ["installed"]


async def _preset(client, headers):
    result = await client.get("/api/services/catalog", headers=headers)
    assert result.status_code == 200, result.text
    return next((item["definition"] for item in result.json()["entries"]
                 if item["definition"]["code"] == "synthetic-preset"), None)


@pytest.mark.asyncio
async def test_development_samples_appear_without_import_and_publish_their_presets(client, monkeypatch):
    from app.document import formats
    from app.plugin import service
    from plugins.sample.drawing import CODE, register as register_drawing
    from plugins.sample.inventory import ROOT, register
    from plugins.sample.package import build

    monkeypatch.setattr(service, "_samples", {})
    monkeypatch.setattr(service, "_sample_presets", ())
    monkeypatch.setattr(service, "_disabled_samples", frozenset())
    monkeypatch.setattr(formats, "registry", formats.DocumentFormatRegistry())
    monkeypatch.setattr(formats, "_native_registered", False)
    monkeypatch.setattr(formats, "_format_availability", {})
    register()
    register_drawing(available=lambda: service.development_sample_is_active(CODE))
    admin = await _login(client, "PLUGIN_EDIT", "SERVICE_EDIT", "DOCUMENT_ACCESS")
    reader = await _login(client, "PLUGIN_ACCESS")
    sample_codes = {"sample.drawing", "sample.rest", "sample.mcp"}
    assert (await client.get("/api/plugins", headers=admin)).json() == []
    assert (await client.get("/api/plugins/sample.drawing", headers=admin)).status_code == 404
    drawing_path = "/api/plugins/sample.drawing/1.0.0"
    sample_confirmation = {"source": "development_sample"}
    assert (await client.post(f"{drawing_path}/deactivate", headers=admin, json=sample_confirmation)).status_code == 404
    monkeypatch.setattr(settings, "APP_ENV", "dev")
    result = await client.get("/api/plugins", headers=admin)
    assert result.status_code == 200, result.text
    entries = {item["manifest"]["code"]: item for item in result.json()}
    assert set(entries) == sample_codes
    assert all(item["source"] == "development_sample" and item["active"] for item in entries.values())
    detail = await client.get("/api/plugins/sample.drawing", headers=admin)
    assert detail.json()["releases"][0]["manifest"]["contributions"][0]["family"] == "document_format"
    assert (await client.post("/api/plugins/sample.drawing/1.0.0/remove", headers=admin,
                              json={"host_identity": "a" * 64})).status_code == 409
    assert (await client.post(f"{drawing_path}/deactivate", headers=reader, json=sample_confirmation)).status_code == 403
    assert (await client.post(f"{drawing_path}/deactivate", headers=admin, json=sample_confirmation)).json()["active"] is False
    assert CODE not in formats.document_format_codes()
    assert (await client.get("/api/plugins/sample.drawing", headers=admin)).json()["releases"][0]["active"] is False
    monkeypatch.setattr(service, "_disabled_samples", frozenset())
    await service.reconcile_executable_plugins()
    assert CODE not in formats.document_format_codes()
    assert (await client.post(f"{drawing_path}/activate", headers=admin, json=sample_confirmation)).json()["active"] is True
    assert CODE in formats.document_format_codes()
    catalogue = await client.get("/api/services/catalog", headers=admin)
    assert catalogue.status_code == 200, catalogue.text
    for name, protocol in (("rest", "rest.api"), ("mcp", "http.mcp")):
        row = next(item for item in catalogue.json()["entries"] if item["definition"]["code"] == f"sample-{name}")
        assert row["compatible"] and row["definition"]["capabilities"] == [protocol]
        assert row["definition"]["connection_schema"]["params"]["url"]["default"] == entries[f"sample.{name}"]["endpoint"]
        saved = await client.post("/api/services", headers=admin, json=row["definition"])
        assert saved.status_code == 201, saved.text
    rest_path = "/api/plugins/sample.rest/1.0.0"
    assert (await client.post(f"{rest_path}/deactivate", headers=admin, json=sample_confirmation)).json()["active"] is False
    catalogue = await client.get("/api/services/catalog", headers=admin)
    assert "sample-rest" not in {row["definition"]["code"] for row in catalogue.json()["entries"]}
    assert (await client.post(f"{rest_path}/activate", headers=admin, json=sample_confirmation)).json()["active"] is True
    key = Ed25519PrivateKey.generate()
    monkeypatch.setattr(type(settings), "APP_VERSION", "0.2.0")
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", {"sample": key.public_key().public_bytes_raw().hex()})
    archive = build(ROOT / "rest", key)
    report = await _preview(client, admin, archive)
    assert (await _install(client, admin, archive, report)).status_code == 200
    assert (await client.post(f"{rest_path}/activate", headers=admin, json=sample_confirmation)).status_code == 409
    assert (await _change(client, admin, report, "activate")).status_code == 200
    assert (await _change(client, admin, report, "deactivate")).status_code == 200
    assert (await _change(client, admin, report, "remove")).status_code == 200
    catalogue = await client.get("/api/services/catalog", headers=admin)
    assert "sample-rest" not in {row["definition"]["code"] for row in catalogue.json()["entries"]}


@pytest.mark.parametrize(("options", "error"), [
    ({"tampered": True}, "invalid_signature"),
    ({"extra_file": "../outside"}, "invalid_bundle"),
    ({"extra_file": "entrypoint.py"}, "invalid_bundle"),
])
def test_bundle_rejects_unverified_or_undeclared_members(bundle_factory, options, error):
    with pytest.raises(BundleError, match=error):
        read_bundle(bundle_factory(**options))


@pytest.mark.parametrize("changes", [
    {"maximum_galaris_version_exclusive": "0.1.0"},
    {"label": {"en": "   ", "fr": "Studio de test"}},
    {"description": {"en": "Synthetic", "fr": "Synthétique", "extra": "unexpected"}},
    {"format_version": 2, "python_requirements": ["synthetic-dependency==1.0"]},
    {"version": "1.01.0"},
])
def test_native_verifier_rejects_a_validly_signed_manifest_that_breaks_its_contract(bundle_factory, changes):
    from app.plugin.native_verification import verify_archive

    with pytest.raises(BundleError, match="invalid_bundle"):
        verify_archive(bundle_factory(changes=changes), settings.PLUGIN_TRUSTED_PUBLISHERS)


@pytest.mark.parametrize("options", [
    {"preset_changes": {"mcp_config": {"type": "stdio"}}},
    {"preset_changes": {"mcp_config": {"type": "http", "headers": {"X-Synthetic": "sample"}}}},
    {"preset_changes": {"mcp_config": {"type": "http", "auth": {"token_static": "sample"}}}},
    {"preset_changes": {"listener_config": {"connection_key": "test-key", "token": "sample"}}},
    {"preset_changes": {"connection_schema": {"params": {"token": {"type": "password", "default": "sample"}}}}},
    {"preset_changes": {"code": "other-service"}},
    {"preset_changes": {"catalog": {"version": "1.0.0", "plugin_code": "other.example"}}},
    {"preset_source": b"code: synthetic-preset\nlabel: &label Test\ncatalog: {version: 1.0.0}\nother: *label"},
    {"preset_source": b"code: synthetic-preset\ncode: synthetic-preset\nlabel: Test\ncatalog: {version: 1.0.0}"},
])
def test_native_verifier_checks_portability_and_provenance_of_signed_presets(bundle_factory, options):
    from app.plugin.native_verification import verify_archive

    with pytest.raises(BundleError, match="invalid_bundle"):
        verify_archive(bundle_factory(**options), settings.PLUGIN_TRUSTED_PUBLISHERS)


@pytest.mark.parametrize("changes", [
    {"label": 17},
    {"label": "Synthetic Ｇａｌａｒｉｓ extension"},
    {"label": "Synthetic Galariẞ extension"},
    {"catalog": {"version": "1.0", "documentation": "example"}},
    {"catalog": {"version": "1.0.0", "format_version": "0"}},
    {"capabilities": [" rest.api ", " other.api"]},
    {"mcp_config": {"type": "http", "auth": {"type": "unknown"}}},
    {"rest_config": {"base_url": "https://service.example.test", "timeout": 301}},
    {"rest_config": {"base_url": "https://account@service.example.test"}},
    {"rest_config": {"base_url": "https://service.example.test", "header_params": {"Host": "host"}}},
    {"rest_config": {"base_url": "${connection:url}", "auth": {"type": "query", "query_name": "bad key"}}},
    {"rest_config": {"base_url": "https://service.example.test", "unexpected": True}},
    {"mail_config": {"settings": {"host": 42}}},
    {"calendar_config": {"token": "not-a-protocol-field"}},
    {"messenger_config": {"settings": {"host": "https://service.example.test"}}},
    {"file_share_config": {"service": "synthetic"}},
    {"listener_config": {"url": "https://service.example.test"}},
    {"connection_schema": {"params": {"count": {"type": "integer", "options": [{"value": "1.5"}]}}}},
    {"connection_schema": {"params": {"kind": {"options": [{"value": "yes"}, {"value": "yes"}]}}}},
    {"connection_schema": {"params": {"kind": {"default": "missing", "options": [{"value": "yes"}]}}}},
    {"task_config": {"objective": []}},
    {"icon": {"media_type": "image/svg+xml", "encoding": "text",
        "data": "<svg><foreignObject/></svg>"}},
    {"icon": {"media_type": "image/svg+xml", "encoding": "text",
        "data": '<svg fill="U&#82;L(https://service.example.test)"/>'}},
    {"icon": {"media_type": "image/svg+xml", "encoding": "text",
        "data": "<svg></svg><svg></svg>"}},
    {"icon": {"media_type": "image/png", "encoding": "base64", "data": "bm90IGFuIGltYWdl"}},
])
def test_native_verifier_rejects_signed_definitions_invalid_for_service_creation(bundle_factory, changes):
    from app.plugin.native_verification import verify_archive
    from app.services import ServiceCreate

    content = bundle_factory(preset_changes=changes)
    with ZipFile(BytesIO(content)) as archive:
        definition = archive.read("services/synthetic-preset.yaml")
    with pytest.raises(ValueError):
        ServiceCreate.model_validate_json(definition)
    with pytest.raises(BundleError, match="invalid_bundle"):
        verify_archive(content, settings.PLUGIN_TRUSTED_PUBLISHERS)


@pytest.mark.parametrize("icon_format", ["SVG", "PNG", "GIF", "APNG"])
def test_native_verifier_preserves_valid_service_contracts(bundle_factory, icon_format):
    from PIL import Image

    from app.plugin.native_verification import verify_archive
    from app.services import ServiceCreate

    if icon_format == "SVG":
        icon = {"media_type": "image/svg+xml", "encoding": "text",
                "data": '<svg xmlns="http://www.w3.org/2000/svg"><path d="M0 0 L1 1"/></svg>'}
    else:
        raster = BytesIO()
        image = Image.new("RGB", (4, 4), "#173321")
        if icon_format == "APNG":
            image.save(raster, format="PNG", save_all=True,
                append_images=[Image.new("RGB", (4, 4), "#8f2312")])
        else:
            image.save(raster, format=icon_format)
        icon = {"media_type": "image/png" if icon_format == "APNG" else f"image/{icon_format.lower()}",
                "encoding": "base64", "data": b64encode(raster.getvalue()).decode("ascii")}
    changes = {
        "icon": icon,
        "capabilities": [" rest.api ", "http.mcp", "custom.file_share"],
        "rest_config": {"base_url": "${connection:url}", "timeout": "4.0",
                        "auth": {"type": "header", "header_name": "X-Delegated-Token"}},
        "mcp_config": {"type": "http", "auth": {"type": "oauth"}},
        "connection_schema": {"params": {"count": {
            "type": "integer", "required": "off", "default": "١_٢",
            "options": [{"value": "١_٢"}, {"value": "-7"}],
        }}},
    }
    content = bundle_factory(preset_changes=changes)
    verified = verify_archive(content, settings.PLUGIN_TRUSTED_PUBLISHERS)
    [native] = verified.presets
    with ZipFile(BytesIO(content)) as archive:
        original = json.loads(archive.read("services/synthetic-preset.yaml"))
    original["catalog"].update(plugin_code="example.studio", plugin_version="1.0.0")
    assert ServiceCreate.model_validate(native).model_dump() == ServiceCreate.model_validate(original).model_dump()
    assert verified.digest == sha256(content).hexdigest()


@pytest.mark.parametrize(("change", "error"), [
    ("deflated", None),
    ("duplicate", "invalid_bundle"),
    ("symlink", "invalid_bundle"),
    ("header_mismatch", "invalid_bundle"),
    ("oversized_member", "archive_too_large"),
])
def test_archive_reader_enforces_member_type_and_bounded_expansion(bundle_factory, change, error):
    with ZipFile(BytesIO(bundle_factory())) as original:
        files = {name: original.read(name) for name in original.namelist()}
    name = "services/synthetic-preset.yaml"
    destination = BytesIO()
    with ZipFile(destination, "w", compression=ZIP_DEFLATED) as archive:
        for path, content in files.items():
            if path == name and change == "symlink":
                member = ZipInfo(path)
                member.create_system = 3
                member.external_attr = (S_IFLNK | 0o777) << 16
                archive.writestr(member, content)
            elif path == name and change == "oversized_member":
                archive.writestr(path, b"x" * (512 * 1024 + 1))
            else:
                archive.writestr(path, content)
        if change == "duplicate":
            with pytest.warns(UserWarning, match="Duplicate name"):
                archive.writestr(name, files[name])
    content = destination.getvalue()
    if change == "header_mismatch":
        # Change only the first copy of the filename, in its local ZIP header.
        content = content.replace(name.encode(), name.replace("preset", "mutate").encode(), 1)
    if error is not None:
        with pytest.raises(BundleError, match=error):
            read_bundle(content)
    else:
        bundle = read_bundle(content)
        assert bundle.digest == sha256(content).hexdigest()
        assert [preset.code for preset in bundle.presets] == ["synthetic-preset"]


def test_catalogue_publication_checks_provenance_and_preserves_release_history(
    bundle_factory, monkeypatch, tmp_path, preview_sample_source,
):
    from concurrent.futures import ThreadPoolExecutor
    import os
    import subprocess
    import sys
    from threading import Barrier

    from cryptography.exceptions import InvalidSignature
    from cryptography.hazmat.primitives import serialization

    from app.plugin import publication
    from app.plugin.publication import stage_catalogue
    from app.plugin.remote_catalog import verify_signed_index
    from plugins.sample.package import build

    candidates = tmp_path / "candidates"
    candidates.mkdir()
    package = candidates / "sample.zip"
    proof = candidates / "sample.qualification.json"
    signature = candidates / "sample.qualification.sig"
    catalogue_key = Ed25519PrivateKey.generate()
    qualification_key = Ed25519PrivateKey.generate()
    signing_file = tmp_path / "catalogue.pem"
    signing_file.write_bytes(catalogue_key.private_bytes(
        serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption(),
    ))
    reviewer = tmp_path / "qualification-public.hex"
    reviewer.write_text(qualification_key.public_key().public_bytes_raw().hex() + "\n")
    release = bundle_factory()
    digest = sha256(release).hexdigest()
    evidence = {
        "format_version": 1, "digest": digest, "source_repository": "https://source.example.test/studio",
        "source_commit": "a" * 40, "report_digest": "b" * 64,
        "checks": ["bundle", "compatibility", "permissions", "localization", "lifecycle"],
    }

    def attest():
        body = json.dumps(evidence).encode()
        proof.write_bytes(body)
        signature.write_bytes(qualification_key.sign(body))

    package.write_bytes(release)
    attest()
    head = tmp_path / "first"
    signature.write_bytes(b"x" * 64)
    with pytest.raises(InvalidSignature):
        stage_catalogue(candidates, head, signing_file, reviewer)
    assert not head.exists()
    attest()
    package.write_bytes(bundle_factory("1.1.0"))
    with pytest.raises(ValueError, match="archive digest"):
        stage_catalogue(candidates, head, signing_file, reviewer)

    nonportable = bundle_factory(preset_changes={"listener_config": {
        "connection_key": "test-key", "token": "synthetic-literal",
    }})
    package.write_bytes(nonportable)
    evidence["digest"] = sha256(nonportable).hexdigest()
    attest()
    with pytest.raises(BundleError, match="invalid_bundle"):
        stage_catalogue(candidates, head, signing_file, reviewer)
    assert not head.exists() and not list(tmp_path.glob(".plugin-catalogue-*"))
    invalid_definition = bundle_factory(preset_changes={"label": 17})
    package.write_bytes(invalid_definition)
    evidence["digest"] = sha256(invalid_definition).hexdigest()
    attest()
    with pytest.raises(BundleError, match="invalid_bundle"):
        stage_catalogue(candidates, head, signing_file, reviewer)
    assert not head.exists() and not list(tmp_path.glob(".plugin-catalogue-*"))
    evidence["digest"] = digest
    attest()
    package.write_bytes(release)
    first = stage_catalogue(candidates, head, signing_file, reviewer)
    with pytest.raises(FileExistsError):
        stage_catalogue(candidates, head, signing_file, reviewer)
    signed = (head / "index.sig").read_bytes() + (head / "index.json").read_bytes()
    assert verify_signed_index(signed, catalogue_key.public_key().public_bytes_raw()) == first
    duplicate = json.loads(signed[64:])
    duplicate["releases"].append({**duplicate["releases"][0], "digest": "9" * 64})
    invalid_body = json.dumps(duplicate).encode()
    with pytest.raises(ValueError, match="Invalid signed catalogue index"):
        verify_signed_index(catalogue_key.sign(invalid_body) + invalid_body, catalogue_key.public_key().public_bytes_raw())
    assert (head / "archives" / f"{digest}.zip").read_bytes() == release
    assert (head / "qualification" / f"{digest}.json").read_bytes() == proof.read_bytes()

    # Competing native publishers must not replace the first signed directory.
    barrier = Barrier(2, timeout=15)

    def publish_to_shared_directory():
        barrier.wait()
        try:
            return stage_catalogue(candidates, shared, signing_file, reviewer)
        except FileExistsError:
            return None

    shared = tmp_path / "shared"
    with monkeypatch.context() as change, ThreadPoolExecutor(max_workers=2) as workers:
        def unexpected_host_validation(_presets):
            pytest.fail("Native publication must not require Python Service validation")

        change.setattr(publication, "validate_presets", unexpected_host_validation)
        concurrent = [workers.submit(publish_to_shared_directory) for _ in range(2)]
        [committed] = [result for future in concurrent if (result := future.result()) is not None]
    envelope = (shared / "index.sig").read_bytes() + (shared / "index.json").read_bytes()
    assert verify_signed_index(envelope, catalogue_key.public_key().public_bytes_raw()) == committed
    assert not list(tmp_path.glob(".plugin-catalogue-*"))

    package.unlink()
    retained = tmp_path / "retained"
    carried = stage_catalogue(candidates, retained, signing_file, reviewer, previous=head)
    assert carried.sequence == first.sequence + 1 and carried.releases == first.releases
    assert (retained / "archives" / f"{digest}.zip").read_bytes() == release
    stored_signature = retained / "qualification" / f"{digest}.sig"
    assert stored_signature.read_bytes() == signature.read_bytes()
    stored_signature.write_bytes(b"x" * 64)
    with pytest.raises(InvalidSignature):
        stage_catalogue(candidates, tmp_path / "tampered", signing_file, reviewer, previous=retained)
    assert not (tmp_path / "tampered").exists() and not list(tmp_path.glob(".plugin-catalogue-*"))

    second = tmp_path / "second"
    result = subprocess.run(
        (sys.executable, "-m", "app.plugin.publication", str(candidates), str(second),
         "--catalogue-key", str(signing_file), "--qualification-key", str(reviewer),
         "--previous", str(retained), "--revoke", digest),
        env={**os.environ, "PLUGIN_TRUSTED_PUBLISHERS": json.dumps(settings.PLUGIN_TRUSTED_PUBLISHERS)},
        capture_output=True, timeout=30, check=False,
    )
    assert result.returncode == 0, result.stderr.decode()
    envelope = (second / "index.sig").read_bytes() + (second / "index.json").read_bytes()
    index = verify_signed_index(envelope, catalogue_key.public_key().public_bytes_raw())
    assert index.sequence == carried.sequence + 1
    assert index.revoked == [digest] and index.releases == first.releases
    assert not list((second / "archives").iterdir())
    assert (head / "archives" / f"{digest}.zip").read_bytes() == release
    package.write_bytes(release)
    with pytest.raises(ValueError, match="non-revoked"):
        stage_catalogue(candidates, tmp_path / "third", signing_file, reviewer, previous=second)
    native_key = Ed25519PrivateKey.generate()
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", {
        **settings.PLUGIN_TRUSTED_PUBLISHERS, "sample": native_key.public_key().public_bytes_raw().hex(),
    })
    package.write_bytes(build(preview_sample_source, native_key))
    with pytest.raises(ValueError, match="declarative plugins only"):
        stage_catalogue(candidates, tmp_path / "native", signing_file, reviewer)


@pytest.mark.asyncio
async def test_process_worker_follows_committed_selection_and_restores_it_after_restart(
    committed_database, monkeypatch, tmp_path,
):
    import sys
    from types import SimpleNamespace

    from sqlalchemy import func

    from app.llm.provider_catalog import get_provider_profile
    from app.plugin import runtime, service
    from plugins.sample.package import build
    from scripts import process_worker

    key = Ed25519PrivateKey.generate()
    publishers = {"fixture": key.public_key().public_bytes_raw().hex()}
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", publishers)
    monkeypatch.setattr(settings, "PLUGIN_EXECUTABLE_PUBLISHERS", ["fixture"])
    monkeypatch.setattr(type(settings), "APP_VERSION", "0.2.0")
    monkeypatch.setenv("PLUGIN_TRUSTED_PUBLISHERS", json.dumps(publishers))
    monkeypatch.setenv("PLUGIN_EXECUTABLE_PUBLISHERS", '["fixture"]')
    async with get_db_session() as db:
        database = await db.scalar(select(func.current_database()))
    monkeypatch.setenv("POSTGRES_DB", database)
    launcher = tmp_path / "worker"
    launcher.write_text(f"#!{sys.executable}\n"
        "import asyncio, sys\n"
        "from core import settings\n"
        "type(settings).APP_VERSION = '0.2.0'\n"
        "from scripts.process_worker import run_worker\n"
        "asyncio.run(run_worker(int(sys.argv[-1])))\n")
    launcher.chmod(0o700)
    monkeypatch.setattr(process_worker, "sys", SimpleNamespace(executable=str(launcher)))

    code = "fixture.worker-profile"
    names = {"fr": "Profil synthétique", "en": "Synthetic profile"}
    (tmp_path / "manifest.json").write_text(json.dumps({
        "format_version": 3, "code": code, "version": "1.0.0", "label": names, "description": names,
        "minimum_galaris_version": "0.1.0", "maximum_galaris_version_exclusive": "1.0.0",
        "contributions": [{"family": "llm_provider", "code": code, "label": names, "contract_version": 2}],
    }))
    (tmp_path / "backend").mkdir()
    (tmp_path / f"backend/{code}.json").write_text(json.dumps({
        "base_url": "https://synthetic.invalid/v1", "auth_type": "api_key", "protocol": "chat_completions",
    }))
    archive = build(tmp_path, key)
    bundle = read_bundle(archive)
    worker = process_worker.ProcessWorker()

    async def wait_for_generation(expected):
        async with asyncio.timeout(15):
            while worker.plugin_generation != expected:
                assert worker.is_running()
                await asyncio.sleep(0.1)

    async with get_db_session():
        await service.restore_executable_plugins()
        await service.install(bundle, archive, bundle.digest, False, service.host_identity())
    empty = runtime.generation_fingerprint()
    try:
        async with asyncio.timeout(30):
            await worker.start()
        assert worker.plugin_generation == empty
        async with get_db_session():
            await service.change_state(code, "1.0.0", "activate", service.host_identity())
        selected = runtime.generation_fingerprint()
        assert selected != empty and get_provider_profile(code) is not None
        await wait_for_generation(selected)

        previous_pid = worker.process.pid
        await worker.stop()
        async with asyncio.timeout(30):
            await worker.start()
        assert worker.process.pid != previous_pid
        assert worker.plugin_generation == selected

        async with get_db_session():
            await service.change_state(code, "1.0.0", "deactivate", service.host_identity())
            await service.change_state(code, "1.0.0", "remove", service.host_identity())
        assert get_provider_profile(code) is None
        await wait_for_generation(empty)
    finally:
        await worker.stop()
        async with get_db_session():
            await service.change_state(code, "1.0.0", "deactivate", service.host_identity())


@pytest.mark.asyncio
async def test_executable_archive_publishes_both_entry_points_and_keeps_documents_on_removal(
    client, monkeypatch, tmp_path, memory_storage, diagnostic_directory,
):
    from app.document import formats, wasm_codec
    from app.llm import provider_catalog
    from app.plugin import native_registry, runtime
    import plugin_composition
    from plugins.sample.package import build

    monkeypatch.setattr(runtime, "_active", {})
    monkeypatch.setattr(plugin_composition, "_loaded", {})
    monkeypatch.setattr(provider_catalog, "_plugin_providers", {})
    monkeypatch.setattr(formats, "_plugin_registry", formats.DocumentFormatRegistry())
    key = Ed25519PrivateKey.generate()
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", {"example": key.public_key().public_bytes_raw().hex()})
    monkeypatch.setattr(type(settings), "APP_VERSION", "0.2.0")
    name = {"fr": "Exemple binaire", "en": "Binary sample"}
    manifest = {
        "format_version": 3, "code": "example.binary", "version": "1.0.0", "label": name, "description": name,
        "minimum_galaris_version": "0.1.0", "maximum_galaris_version_exclusive": "1.0.0",
        "contributions": [{"family": "document_format", "code": "example.binary", "label": name,
                           "contract_version": 2, "version": 1,
                           "wasm": {"media_type": "application/x-binary-note", "source_extension": ".binary-note",
                                    "max_input_bytes": 16384, "max_text_bytes": 16384}},
                          {"family": "llm_provider", "code": "example.binary.ai", "label": name, "contract_version": 2}],
    }
    (tmp_path / "backend").mkdir()
    (tmp_path / "frontend").mkdir()
    backend = tmp_path / "backend/example.binary.wasm"
    module = Path("/opt/galaris/samples/document-note.wasm").read_bytes()
    initial = b"NOTE\x01\xfffixture"
    replacement_bytes = b"NOTE\x01\xffsaved"
    backend.write_bytes(module)
    (tmp_path / "backend/example.binary.bin").write_bytes(initial)
    browser_code = 'export function createFormat() { return {}; }'
    qualification_errors = []

    async def verify_document_modules(bundle):
        if qualification_errors:
            raise ValueError("Synthetic Chromium module failure")
        assert bundle.assets["frontend/example.binary.mjs"] == browser_code.encode()

    monkeypatch.setattr(runtime, "verify_document_modules", verify_document_modules)
    (tmp_path / "frontend/example.binary.mjs").write_text(browser_code)
    (tmp_path / "backend/example.binary.ai.json").write_text(json.dumps({
        "base_url": "https://synthetic.invalid/v1", "auth_type": "api_key", "protocol": "chat_completions",
    }))
    (tmp_path / "manifest.json").write_text(json.dumps(manifest))
    archive = build(tmp_path, key)
    admin = await _login(client, "PLUGIN_EDIT", "DOCUMENT_EDIT")
    report = await _preview(client, admin, archive)
    assert report["compatibility"] == "native_publisher_required" and not report["can_force"]
    assert (await _install(client, admin, archive, report)).status_code == 409
    monkeypatch.setattr(settings, "PLUGIN_EXECUTABLE_PUBLISHERS", ["example"])
    report = await _preview(client, admin, archive)
    assert (await _install(client, admin, archive, report)).status_code == 200
    asset = f"/api/plugins/assets/{report['digest']}/example.binary.mjs"
    assert (await client.get(asset)).status_code == 404

    def unexpected_document_subprocess(*_args, **_kwargs):
        pytest.fail("The registry must qualify the starter source without a host subprocess")

    with monkeypatch.context() as native_only:
        native_only.setattr(wasm_codec, "run_core_rule", unexpected_document_subprocess)
        assert (await _change(client, admin, report, "activate")).status_code == 200
    profile = provider_catalog.get_provider_profile("example.binary.ai")
    assert profile is not None and profile.provider_type == "openai_compatible"
    response = await client.get(asset)
    assert response.status_code == 200 and response.text == browser_code
    assert response.headers["content-type"].startswith("text/javascript")
    catalogue = await client.get("/api/documents/formats", headers=admin)
    [declaration] = [item for item in catalogue.json() if item["code"] == "example.binary"]
    assert declaration["plugin_editor"]["module_url"] == asset
    user = await client.get("/api/auth/me", headers=admin)
    editor = {**admin, "X-Editorial-Profile-Version": "1"}
    created = await client.post("/api/documents", headers=editor, json={"owner_kind": "user", "owner_id": user.json()["id"],
        "title": "Synthetic archive document", "document_format": "example.binary"})
    assert created.status_code == 201, created.text
    path = "/api/documents/" + created.json()["id"]
    saved = await client.patch(path, headers=editor, json={
        "expected_revision": 1, "payload": {"base64": b64encode(replacement_bytes).decode()},
    })
    assert saved.status_code == 200 and saved.json()["revision"] == 2, saved.text

    manifest["version"] = "2.0.0"
    (tmp_path / "manifest.json").write_text(json.dumps(manifest))
    backend.write_bytes(b"\x00asm\x01\x00\x00\x00")
    broken_archive = build(tmp_path, key)
    broken = await _preview(client, admin, broken_archive)
    assert (await _install(client, admin, broken_archive, broken)).status_code == 200
    failed = await _change(client, admin, broken, "activate")
    assert failed.status_code == 409 and failed.json()["detail"] == "activation_error"
    assert (await client.get(asset)).status_code == 200
    reports = [json.loads(path.read_text()) for path in diagnostic_directory.glob("update-*.json")]
    [failure] = [report for report in reports if report["details"]["plugin_version"] == "2.0.0"]
    assert failure["details"] == {"command": "plugin:activate", "stage": "prepare_registries",
                                  "plugin_code": "example.binary", "plugin_version": "2.0.0",
                                  "archive_fingerprint": broken["digest"][:16]}
    assert failure["causes"][0]["type"] == "ValueError"
    assert failure["causes"][0]["locations"]
    detail = await client.get("/api/plugins/example.binary", headers=admin)
    assert detail.json()["events"][0]["operation"] == "activation_error"
    manifest["version"] = "3.0.0"
    (tmp_path / "manifest.json").write_text(json.dumps(manifest))
    backend.write_bytes(module)
    browser_failure_archive = build(tmp_path, key)
    browser_failure = await _preview(client, admin, browser_failure_archive)
    assert (await _install(client, admin, browser_failure_archive, browser_failure)).status_code == 200
    qualification_errors.append("load")
    failed = await _change(client, admin, browser_failure, "activate")
    qualification_errors.clear()
    assert (failed.status_code, failed.json()["detail"]) == (409, "activation_error")
    assert (await client.get(asset)).status_code == 200
    reports = [json.loads(path.read_text()) for path in diagnostic_directory.glob("update-*.json")]
    [failure] = [report for report in reports if report["details"]["plugin_version"] == "3.0.0"]
    assert failure["details"]["stage"] == "verify_browser_modules"
    from app.plugin.facade import restore_executable_plugins

    manifest["version"] = "4.0.0"
    (tmp_path / "manifest.json").write_text(json.dumps(manifest))
    (tmp_path / "backend/example.binary.bin").write_bytes(b"synthetic invalid starter")
    invalid_starter_archive = build(tmp_path, key)
    invalid_starter = await _preview(client, admin, invalid_starter_archive)
    assert (await _install(client, admin, invalid_starter_archive, invalid_starter)).status_code == 200
    with monkeypatch.context() as native_only:
        native_only.setattr(wasm_codec, "run_core_rule", unexpected_document_subprocess)
        failed = await _change(client, admin, invalid_starter, "activate")
        assert (failed.status_code, failed.json()["detail"]) == (409, "activation_error")
        async with get_db_session():
            await restore_executable_plugins()
    assert (await client.get(asset)).status_code == 200

    registry_record = await native_registry.selected("example.binary")
    assert registry_record is not None
    tampered_manifest = json.loads(registry_record.manifest)
    tampered_manifest["label"]["en"] = "Tampered registry label"
    async with get_db_session() as db:
        await db.execute(update(PluginRelease).where(PluginRelease.digest == report["digest"])
                         .values(manifest=json.dumps(tampered_manifest)))
    with pytest.raises(BundleError, match="invalid_bundle"):
        await native_registry.prepare_archive(registry_record)
    async with get_db_session() as db:
        await db.execute(update(PluginRelease).where(PluginRelease.digest == report["digest"])
                         .values(manifest=registry_record.manifest))

    async with get_db_session() as db:
        await db.execute(update(PluginRelease).where(PluginRelease.digest == report["digest"]).values(archive=b"invalid zip"))
    async with get_db_session():
        await restore_executable_plugins()
    detail = await client.get("/api/plugins/example.binary", headers=admin)
    assert detail.status_code == 200, detail.text
    [selected] = [release for release in detail.json()["releases"] if release["selected"]]
    assert selected["manifest"]["version"] == "1.0.0" and not selected["active"]
    reports = [json.loads(path.read_text()) for path in diagnostic_directory.glob("update-*.json")]
    [startup] = [report for report in reports if report["details"]["command"] == "plugin:startup"]
    assert startup["details"]["stage"] == "verify_archive"
    assert "invalid_bundle" in startup["causes"][0]["message"]
    assert (await client.get(asset)).status_code == 404
    assert provider_catalog.get_provider_profile("example.binary.ai") is None
    assert (await client.get(f"{path}/source", headers=editor)).content == replacement_bytes
    assert (await client.get(f"{path}/source?revision=1", headers=editor)).content == initial

    async with get_db_session() as db:
        await db.execute(update(PluginRelease).where(PluginRelease.digest == report["digest"]).values(archive=archive))
    retried = await _change(client, admin, report, "activate")
    assert retried.status_code == 200 and retried.json()["active"], retried.text
    assert (await client.get(asset)).status_code == 200
    assert provider_catalog.get_provider_profile("example.binary.ai") is not None

    monkeypatch.setattr(settings, "APP_ENV", "dev")
    monkeypatch.setattr(type(settings), "APP_VERSION", "feature/plugins")
    forced = await _preview(client, admin, archive)
    renewed = await _install(client, admin, archive, forced, force=True)
    assert renewed.status_code == 200 and not renewed.json()["selected"], renewed.text
    assert (await client.get(asset)).status_code == 404
    assert provider_catalog.get_provider_profile("example.binary.ai") is None
    assert (await _change(client, admin, forced, "activate")).json()["active"]

    assert (await _change(client, admin, forced, "deactivate")).status_code == 200
    assert (await _change(client, admin, forced, "remove")).status_code == 200
    assert provider_catalog.get_provider_profile("example.binary.ai") is None
    assert (await client.get(asset)).status_code == 404
    assert (await client.get(f"{path}/source", headers=editor)).content == replacement_bytes
    assert (await client.get(f"{path}/source?revision=1", headers=editor)).content == initial

    # Model an installation that was selected by the previous runtime.
    from app.plugin.native_registry import registry_transaction
    from app.plugin.service import host_identity

    legacy_source = b"raise RuntimeError('Synthetic legacy plugin must never run')"
    legacy_manifest = {
        **manifest, "format_version": 2, "version": "0.9.0", "contributions": [{
            "family": "document_format", "code": "example.binary", "label": name,
            "contract_version": 1, "version": 1, "sha256": sha256(legacy_source).hexdigest(),
            "frontend_sha256": sha256(browser_code.encode()).hexdigest(),
        }],
    }
    signed_manifest = json.dumps(legacy_manifest).encode()
    destination = BytesIO()
    with ZipFile(destination, "w") as legacy_zip:
        legacy_zip.writestr("manifest.json", signed_manifest)
        legacy_zip.writestr("manifest.sig", key.sign(signed_manifest))
        legacy_zip.writestr("backend/example.binary.py", legacy_source)
        legacy_zip.writestr("frontend/example.binary.mjs", browser_code)
    legacy_archive = destination.getvalue()
    legacy = await _preview(client, admin, legacy_archive)
    assert legacy["compatibility"] == "legacy_executable" and not legacy["can_force"]
    refused = await _install(client, admin, legacy_archive, legacy, force=True)
    assert (refused.status_code, refused.json()) == (409, {"detail": "legacy_executable"})

    async with get_db_session() as db:
        record = PluginRelease(
            code="example.binary", version="0.9.0", digest=legacy["digest"], signer=legacy["signer"],
            manifest=json.dumps(legacy["manifest"]), presets="[]", archive=legacy_archive,
            installed=True, active=True,
        )
        db.add(record)
        await db.flush()
        release_id = record.id
        db.add(PluginEvent(release_id=release_id, operation="activated", forced=False))

    async with registry_transaction({"kind": "reconcile", "wait": True}, host_identity()) as abandoned:
        assert all(record.id != release_id for record in abandoned.selected)
    async with get_db_session() as db:
        assert await db.scalar(select(PluginRelease.active).where(PluginRelease.id == release_id))

    for _ in range(2):
        async with get_db_session():
            await restore_executable_plugins()
    detail = (await client.get("/api/plugins/example.binary", headers=admin)).json()
    [retired] = [release for release in detail["releases"] if release["manifest"]["version"] == "0.9.0"]
    assert retired["installed"] and not retired["selected"] and not retired["active"]
    assert retired["compatibility"] == "legacy_executable"
    history = [event["operation"] for event in detail["events"] if event["version"] == "0.9.0"]
    assert history == ["deactivated", "activated"]
    legacy_asset = f"/api/plugins/assets/{legacy['digest']}/example.binary.mjs"
    assert (await client.get(legacy_asset)).status_code == 404
    assert (await _change(client, admin, legacy, "activate")).json() == {"detail": "legacy_executable"}
    async with get_db_session() as db:
        assert await db.scalar(select(PluginRelease.archive).where(PluginRelease.id == release_id)) == legacy_archive
    assert (await _change(client, admin, legacy, "remove")).is_success
    assert (await client.get(f"{path}/source", headers=editor)).content == replacement_bytes
    assert (await client.get(f"{path}/source?revision=1", headers=editor)).content == initial


@pytest.mark.asyncio
async def test_signed_native_drawing_keeps_authorized_revisions_after_removal(
    client, monkeypatch, tmp_path, memory_storage,
):
    from PIL import Image

    import plugin_composition
    from app.document import formats
    from app.plugin import runtime
    from plugins.sample import __file__ as samples_package
    from plugins.sample.package import build

    monkeypatch.setattr(runtime, "_active", {})
    monkeypatch.setattr(plugin_composition, "_loaded", {})
    monkeypatch.setattr(formats, "_plugin_registry", formats.DocumentFormatRegistry())
    key = Ed25519PrivateKey.generate()
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", {"sample": key.public_key().public_bytes_raw().hex()})
    monkeypatch.setattr(settings, "PLUGIN_EXECUTABLE_PUBLISHERS", ["sample"])
    monkeypatch.setattr(type(settings), "APP_VERSION", "0.3.2")
    sample = Path(samples_package).with_name("drawing")
    manifest = json.loads((sample / "bundle.json").read_text())
    code = manifest["code"]
    (tmp_path / "backend").mkdir()
    (tmp_path / "frontend").mkdir()
    backend = tmp_path / f"backend/{code}.json"
    browser_code = b"export function createFormat() { return {}; }"
    (tmp_path / f"frontend/{code}.mjs").write_bytes(browser_code)

    async def verify_browser(bundle):
        assert bundle.assets[f"frontend/{code}.mjs"] == browser_code

    monkeypatch.setattr(runtime, "verify_document_modules", verify_browser)
    admin = await _login(client, "PLUGIN_EDIT", "DOCUMENT_EDIT")
    admin["X-Editorial-Profile-Version"] = "1"
    owner = (await client.get("/api/auth/me", headers=admin)).json()["id"]

    def archive_for(definition):
        (tmp_path / "manifest.json").write_text(json.dumps(manifest))
        backend.write_bytes(definition)
        return build(tmp_path, key)

    archive = archive_for((sample / "codec.json").read_bytes())
    report = await _preview(client, admin, archive)
    assert report["compatibility"] == "supported"
    assert (await _install(client, admin, archive, report)).is_success
    assert (await _change(client, admin, report, "activate")).is_success
    asset = f"/api/plugins/assets/{report['digest']}/{code}.mjs"
    assert (await client.get(asset)).content == browser_code

    created = await client.post("/api/documents", headers=admin, json={
        "owner_kind": "user", "owner_id": owner, "title": "Synthetic signed PNG", "document_format": code,
    })
    assert created.status_code == 201, created.text
    path = f"/api/documents/{created.json()['id']}"
    initial = await client.get(f"{path}/source", headers=admin)
    assert initial.status_code == 200 and initial.headers["content-type"] == "image/png"
    with Image.open(BytesIO(initial.content)) as canvas:
        assert canvas.size == (960, 640) and canvas.getpixel((0, 0)) == (0, 0, 0, 0)
    output = BytesIO()
    with Image.new("RGBA", (16, 16), "#314a62") as canvas:
        canvas.save(output, format="PNG")
    uploaded = output.getvalue()
    rejected = await client.patch(path, headers=admin, json={
        "expected_revision": 1, "payload": {"base64": b64encode(uploaded[:-12]).decode()},
    })
    assert rejected.status_code == 422, rejected.text
    assert (await client.get(f"{path}/source", headers=admin)).content == initial.content
    update = {"expected_revision": 1, "payload": {"base64": b64encode(uploaded).decode()}}
    saved = await client.patch(path, headers=admin, json=update)
    assert saved.status_code == 200 and saved.json()["revision"] == 2, saved.text
    assert (await client.patch(path, headers=admin, json=update)).status_code == 409

    manifest["version"] = "2.1.0"
    invalid_archive = archive_for(b'{"codec":"unknown"}')
    invalid = await _preview(client, admin, invalid_archive)
    assert (await _install(client, admin, invalid_archive, invalid)).is_success
    assert (await _change(client, admin, invalid, "activate")).json() == {"detail": "activation_error"}
    assert (await client.get(asset)).content == browser_code
    reader = await _login(client, "DOCUMENT_ACCESS")
    assert (await client.get(f"{path}/source?revision=1", headers=reader)).status_code in {403, 404}

    assert (await _change(client, admin, report, "deactivate")).is_success
    assert (await _change(client, admin, report, "remove")).is_success
    assert (await client.get(asset)).status_code == 404
    assert (await client.get(f"{path}/source", headers=admin)).content == uploaded
    assert (await client.get(f"{path}/source?revision=1", headers=admin)).content == initial.content


@pytest.mark.asyncio
async def test_signed_wasm_document_indexes_valid_revisions_without_exposing_sources(
    client, monkeypatch, tmp_path, memory_storage,
):
    import plugin_composition
    from app.document import formats
    from app.plugin import runtime
    from plugins.sample.package import build

    monkeypatch.setattr(runtime, "_active", {})
    monkeypatch.setattr(plugin_composition, "_loaded", {})
    monkeypatch.setattr(formats, "_plugin_registry", formats.DocumentFormatRegistry())
    key = Ed25519PrivateKey.generate()
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", {"sample": key.public_key().public_bytes_raw().hex()})
    monkeypatch.setattr(settings, "PLUGIN_EXECUTABLE_PUBLISHERS", ["sample"])
    monkeypatch.setattr(type(settings), "APP_VERSION", "0.3.2")
    code = "sample.wasm-note"
    label = {"en": "Wasm note", "fr": "Note Wasm"}
    media_type = "application/vnd.sample.note"
    prefix = b"NOTE\x01\xff"
    initial = prefix + b"initialtoken"
    edited = prefix + "Final éxtrait newtoken".encode()
    (tmp_path / "backend").mkdir()
    (tmp_path / "frontend").mkdir()
    module = Path("/opt/galaris/samples/document-note.wasm").read_bytes()
    (tmp_path / f"backend/{code}.wasm").write_bytes(module)
    asset_source = b"export function createFormat() { return {}; }"
    (tmp_path / f"frontend/{code}.mjs").write_bytes(asset_source)

    def archive_for(version, starter):
        (tmp_path / "manifest.json").write_text(json.dumps({
            "format_version": 3, "code": code, "version": version, "label": label, "description": label,
            "minimum_galaris_version": "0.1.0", "maximum_galaris_version_exclusive": "1.0.0",
            "contributions": [{
                "family": "document_format", "code": code, "label": label, "version": 1, "contract_version": 2,
                "wasm": {"media_type": media_type, "source_extension": ".wnote",
                         "max_input_bytes": 64, "max_text_bytes": 24},
            }],
        }))
        (tmp_path / f"backend/{code}.bin").write_bytes(starter)
        return build(tmp_path, key)

    async def verify_browser(bundle):
        assert bundle.assets[f"frontend/{code}.mjs"] == asset_source

    monkeypatch.setattr(runtime, "verify_document_modules", verify_browser)
    admin = await _login(client, "PLUGIN_EDIT", "DOCUMENT_EDIT")
    admin["X-Editorial-Profile-Version"] = "1"
    owner = (await client.get("/api/auth/me", headers=admin)).json()["id"]
    archive = archive_for("1.0.0", initial)
    tampered = BytesIO()
    with ZipFile(BytesIO(archive)) as original, ZipFile(tampered, "w") as modified:
        for name in original.namelist():
            modified.writestr(name, original.read(name) + (b"x" if name.endswith(".bin") else b""))
    refused = await client.post("/api/plugins/preview", headers=admin, files=_upload(tampered.getvalue()))
    assert refused.status_code == 422 and refused.json()["detail"] == "invalid_signature"
    report = await _preview(client, admin, archive)
    assert (await _install(client, admin, archive, report)).is_success
    assert (await _change(client, admin, report, "activate")).is_success
    asset = f"/api/plugins/assets/{report['digest']}/{code}.mjs"
    catalogue = await client.get("/api/documents/formats", headers=admin)
    [description] = [item for item in catalogue.json() if item["code"] == code]
    assert description["media_type"] == media_type and description["plugin_editor"]["module_url"] == asset
    assert (await client.get(asset)).content == asset_source

    created = await client.post("/api/documents", headers=admin, json={
        "owner_kind": "user", "owner_id": owner, "title": "Synthetic signed note", "document_format": code,
    })
    assert created.status_code == 201, created.text
    identity = created.json()["id"]
    path = f"/api/documents/{identity}"
    assert (await client.get(f"{path}/source", headers=admin)).content == initial

    async def search(token, headers=admin):
        result = await client.post("/api/documents/library", headers=headers, json={
            "document_ids": [identity], "query": token,
        })
        assert result.status_code == 200, result.text
        return result.json()["total"]

    assert await search("initialtoken") == 1
    for rejected_source in (b"incorrect header", prefix + b"bad\0text", prefix + b"x" * 25, prefix + b"x" * 64):
        rejected = await client.patch(path, headers=admin, json={
            "expected_revision": 1, "payload": {"base64": b64encode(rejected_source).decode()},
        })
        assert rejected.status_code == 422, rejected.text
    assert await search("initialtoken") == 1
    update = {"expected_revision": 1, "payload": {"base64": b64encode(edited).decode()}}
    saved = await client.patch(path, headers=admin, json=update)
    assert saved.status_code == 200 and saved.json()["revision"] == 2, saved.text
    assert await search("newtoken") == 1 and await search("initialtoken") == 0
    assert (await client.patch(path, headers=admin, json=update)).status_code == 409
    for history, expected, token in ((1, 2, "initialtoken"), (2, 3, "newtoken")):
        restored = await client.post(f"{path}/content-revisions/{history}/restore", headers=admin,
                                     json={"expected_revision": expected})
        assert restored.status_code == 200 and restored.json()["revision"] == expected + 1, restored.text
        assert await search(token) == 1

    imported = await client.post("/api/documents/import", headers=admin, data={"data": json.dumps({
        "owner_kind": "user", "owner_id": owner, "title": "Synthetic imported note",
    })}, files={"file": ("sample.wnote", edited, media_type)})
    assert imported.status_code == 201 and imported.json()["document_format"] == code, imported.text
    assert (await client.get(f"/api/documents/{imported.json()['id']}/source", headers=admin)).content == edited

    invalid_archive = archive_for("2.0.0", b"invalid starter")
    invalid = await _preview(client, admin, invalid_archive)
    assert (await _install(client, admin, invalid_archive, invalid)).is_success
    assert (await _change(client, admin, invalid, "activate")).json() == {"detail": "activation_error"}
    assert (await client.get(asset)).content == asset_source
    reader = await _login(client, "DOCUMENT_ACCESS")
    assert await search("newtoken", headers=reader) == 0
    assert (await client.get(f"{path}/source?revision=1", headers=reader)).status_code in {403, 404}

    assert (await _change(client, admin, report, "deactivate")).is_success
    assert (await _change(client, admin, report, "remove")).is_success
    assert (await client.get(asset)).status_code == 404
    assert (await client.get(f"{path}/source", headers=admin)).content == edited
    assert (await client.get(f"{path}/source?revision=1", headers=admin)).content == initial


@pytest_asyncio.fixture
async def synthetic_file_provider():
    from aiohttp import web
    from aiohttp.test_utils import TestServer

    requests = []
    state = {"mode": "normal"}
    response_started = asyncio.Event()
    release_response = asyncio.Event()

    async def storage(request):
        authorization = request.headers.get("authorization", "")
        requests.append((request.method, request.path, authorization))
        if request.path.endswith("/redirected.txt"):
            return web.Response(status=500)
        values = {"Bearer synthetic-first": b"Account one", "Bearer synthetic-second": b"Account two"}
        if (value := values.get(authorization)) is None:
            return web.Response(status=401)
        headers = {"Content-Type": "text/plain; charset=utf-8", "ETag": '"synthetic"'}
        mode = state["mode"]
        if request.method == "HEAD":
            if mode != "chunked":
                headers["Content-Length"] = str(len(value))
            return web.Response(headers=headers)
        if mode == "redirect":
            raise web.HTTPTemporaryRedirect("/api/plugin-samples/storage/redirected.txt")
        if mode == "normal":
            return web.Response(body=value, headers=headers)
        response = web.StreamResponse(headers=headers)
        await response.prepare(request)
        await response.write(value[:2])
        response_started.set()
        if mode == "wait":
            await release_response.wait()
        await response.write(value[2:])
        return response

    upstream = web.Application()
    upstream.router.add_route("*", "/api/plugin-samples/storage/{name:.*}", storage)
    async with TestServer(upstream) as server:
        try:
            yield str(server.make_url("/api/plugin-samples/storage")), requests, state, response_started, release_response
        finally:
            release_response.set()


@pytest.mark.asyncio
async def test_signed_protocol_uses_standard_service_and_account_resolution(
    client, monkeypatch, tmp_path, synthetic_file_provider,
):
    from shutil import copytree

    import httpx
    import httpx2
    import plugin_composition
    from app.agent.models import Agent, Title
    from app.connection import connection_service
    from app.file_share import ResourceContext, materialize_resource, resource_info, resource_read, resource_list, resource_write
    from app.file_share import bridges
    from app.plugin import runtime
    from app.services.connection_diagnostics import test_saved_connection
    from plugins.sample import __file__ as samples_package
    from plugins.sample.package import build

    monkeypatch.setattr(runtime, "_active", {})
    monkeypatch.setattr(plugin_composition, "_loaded", {})
    monkeypatch.setattr(bridges, "_plugin_bridges", {})
    key = Ed25519PrivateKey.generate()
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", {"sample": key.public_key().public_bytes_raw().hex()})
    monkeypatch.setattr(settings, "PLUGIN_EXECUTABLE_PUBLISHERS", ["sample"])
    monkeypatch.setattr(type(settings), "APP_VERSION", "0.3.2")

    endpoint, requests, state, response_started, release_response = synthetic_file_provider

    async def reject_python_http(_transport, request):
        pytest.fail(f"Python attempted the request at {request.url.path}")

    monkeypatch.setattr(httpx.AsyncHTTPTransport, "handle_async_request", reject_python_http)
    monkeypatch.setattr(httpx2.AsyncHTTPTransport, "handle_async_request", reject_python_http)
    headers = await _login(client, "PLUGIN_EDIT", "SERVICE_EDIT")
    user = await client.get("/api/auth/me", headers=headers)
    assert user.is_success, user.text
    async with get_db_session() as db:
        title = Title(label="Synthetic storage qualification", gender="X")
        db.add(title)
        await db.flush()
        agents = [Agent(user_id=user.json()["id"], title_id=title.id, code=f"file-fixture-{uuid4().hex}",
            first_name="Synthetic", last_name="Storage", agent_driver="internal") for _ in range(2)]
        db.add_all(agents)
        await db.flush()
        first, second = [ResourceContext(agent.id, "internal") for agent in agents]
    sample = Path(samples_package).with_name("file_share")
    archive = build(sample, key)
    declaration = await _preview(client, headers, archive)
    assert declaration["compatibility"] == "supported"
    assert (await _install(client, headers, archive, declaration)).is_success

    async def advertised():
        response = await client.get("/api/services/capabilities", headers=headers)
        assert response.is_success, response.text
        return {protocol["value"] for item in response.json() for protocol in item["protocols"]}

    selection = "sample.storage.file_share"
    assert selection not in await advertised()
    assert (await _change(client, headers, declaration, "activate")).is_success
    assert selection in await advertised()
    replacement = copytree(sample, tmp_path / "replacement")
    manifest_path = replacement / "manifest.json"
    manifest = json.loads(manifest_path.read_text())
    manifest["version"] = "2.1.0"
    manifest_path.write_text(json.dumps(manifest))
    (replacement / "backend/sample.storage.json").write_text(json.dumps({
        "protocol": "http_files", "files": ["../outside.txt"],
    }))
    invalid_archive = build(replacement, key)
    invalid = await _preview(client, headers, invalid_archive)
    assert (await _install(client, headers, invalid_archive, invalid)).is_success
    assert (await _change(client, headers, invalid, "activate")).json() == {"detail": "activation_error"}
    catalogue = await client.get("/api/services/catalog", headers=headers)
    preset = next(item["definition"] for item in catalogue.json()["entries"] if item["definition"]["code"] == "sample-storage")
    preset["file_share_config"]["base_url"] = endpoint
    copied = await client.post("/api/services", headers=headers, json=preset)
    assert copied.status_code == 201, copied.text
    service_id = copied.json()["id"]

    file_uri = "sample-storage://note.txt"
    async with get_db_session():
        account = await connection_service.create_connection(service_id, first.agent_id)
        account_id = account.id
        await connection_service.set_param(account_id, "token", "synthetic-first")
        assert (await test_saved_connection(account_id)).status == "success"
        page = await resource_list(first, "sample-storage://", max_entries=1)
        assert [entry.uri for entry in page.entries] == ["sample-storage://docs/"]
        assert page.truncated and page.next_cursor
        following = await resource_list(first, "sample-storage://", max_entries=1, cursor=page.next_cursor)
        assert not following.truncated and [entry.uri for entry in following.entries] == [file_uri]
        with pytest.raises(ValueError, match="cursor"):
            await resource_list(first, "sample-storage://", cursor="invalid")
        nested = "sample-storage://docs/note.txt"
        assert [entry.uri for entry in (await resource_list(first, "sample-storage://docs/")).entries] == [nested]
        assert (await resource_read(first, nested)).content == "Account one"
        assert (await resource_read(first, file_uri)).content == "Account one"
        info = await resource_info(first, file_uri)
        assert "write" not in info.capabilities
        assert info.size == 11 and info.media_type == "text/plain"
        with pytest.raises(PermissionError, match="read-only"):
            await resource_write(first, file_uri, b"Unauthorized replacement")
        assert all(method in {"HEAD", "GET"} for method, _, _ in requests)
        request_count = len(requests)
        with pytest.raises(FileNotFoundError):
            await resource_read(first, "sample-storage://undeclared.txt")
        with pytest.raises(ValueError, match="sample-storage"):
            await resource_read(second, file_uri)
        assert len(requests) == request_count
        other = await connection_service.create_connection(service_id, second.agent_id)
        await connection_service.set_param(other.id, "token", "synthetic-wrong")
        with pytest.raises(PermissionError, match="rejected"):
            await resource_read(second, file_uri)
        await connection_service.set_param(other.id, "token", "synthetic-second")
        assert (await resource_read(second, file_uri)).content == "Account two"

        destination = tmp_path / "materialized.txt"
        state["mode"] = "chunked"
        with pytest.raises(ValueError, match="byte limit"):
            await materialize_resource(first, file_uri, destination, max_bytes=3)
        assert not destination.exists()

        state["mode"] = "redirect"
        with pytest.raises(OSError, match="did not complete"):
            await resource_read(first, file_uri)
        assert all(path.endswith("/note.txt") for _, path, _ in requests)

        state["mode"] = "wait"
        response_started.clear()
        download = asyncio.create_task(materialize_resource(first, file_uri, destination, max_bytes=11))
        try:
            await asyncio.wait_for(response_started.wait(), 5)
        finally:
            download.cancel()
            result = await asyncio.gather(download, return_exceptions=True)
            release_response.set()
        assert isinstance(result[0], asyncio.CancelledError)
        assert not destination.exists()
        state["mode"] = "normal"

    for action in ("deactivate", "remove"):
        assert (await _change(client, headers, declaration, action)).is_success
    assert selection not in await advertised()
    assert (await client.get(f"/api/services/{service_id}", headers=headers)).json()["capabilities"] == [selection]
    async with get_db_session():
        assert (await test_saved_connection(account_id)).status == "error"
    assert (await _install(client, headers, archive, declaration)).is_success
    assert (await _change(client, headers, declaration, "activate")).is_success
    async with get_db_session():
        assert (await resource_read(first, file_uri)).content == "Account one"
        assert (await resource_read(second, file_uri)).content == "Account two"
    assert (await _change(client, headers, declaration, "deactivate")).is_success


@pytest.mark.asyncio
async def test_catalogue_reuses_signed_archive_preview_and_install(client, bundle_factory, monkeypatch, tmp_path):
    monkeypatch.setattr(settings, "PLUGIN_CATALOG_DIRECTORY", tmp_path)
    archive = bundle_factory()
    (tmp_path / "valid.zip").write_bytes(archive)
    (tmp_path / "invalid.zip").write_bytes(bundle_factory(tampered=True))
    reader = await _login(client, "PLUGIN_ACCESS")
    assert (await client.get("/api/plugins/catalog", headers=reader)).status_code == 403
    editor = await _login(client, "PLUGIN_EDIT")
    result = await client.get("/api/plugins/catalog", headers=editor)
    assert result.status_code == 200, result.text
    [entry] = result.json()
    assert entry == await _preview(client, editor, archive)
    downloaded = await client.get(f"/api/plugins/catalog/{entry['digest']}", headers=editor)
    assert downloaded.status_code == 200 and downloaded.content == archive
    installed = await _install(client, editor, downloaded.content, entry)
    assert installed.status_code == 200 and not installed.json()["active"]


@pytest.mark.asyncio
async def test_remote_catalogue_checks_archive_series_expiry_and_revocation(
    client, bundle_factory, monkeypatch, tmp_path, remote_catalogue_tls,
):
    from datetime import datetime, timedelta, timezone

    from aiohttp import web
    from core import native_runtime
    from app.plugin import catalog

    clock = initial = datetime.now(timezone.utc)

    class Clock(datetime):
        @classmethod
        def now(cls, tz=None):
            return clock if tz is not None else clock.replace(tzinfo=None)

    monkeypatch.setattr(catalog, "datetime", Clock)
    key = Ed25519PrivateKey.generate()
    monkeypatch.setattr(settings, "PLUGIN_CATALOG_DIRECTORY", tmp_path)
    public_key = key.public_key().public_bytes_raw()
    monkeypatch.setattr(settings, "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY", public_key.hex())
    online = True
    body = b""
    signature = b""
    content = bundle_factory()
    remote_bundle = read_bundle(content)
    archive_bytes = content
    local = bundle_factory("1.1.0", code="synthetic-local")
    (tmp_path / "local.zip").write_bytes(local)
    expiry = clock + timedelta(hours=1)
    mode = "normal"
    requested_paths = []

    def publish(sequence, revoked=(), *, invalid_manifest=False, expired=False):
        nonlocal body, signature
        manifest = remote_bundle.manifest.model_dump(mode="json")
        if invalid_manifest:
            manifest["maximum_galaris_version_exclusive"] = manifest["minimum_galaris_version"]
        issued_at = initial - timedelta(hours=2) if expired else clock
        expires_at = initial - timedelta(hours=1) if expired else expiry
        body = json.dumps({"format_version": 1, "sequence": sequence, "issued_at": issued_at.isoformat(),
            "expires_at": expires_at.isoformat(), "revoked": list(revoked), "releases": [{
                "manifest": manifest,
                "digest": remote_bundle.digest, "signer": remote_bundle.signer,
            }]}).encode()
        signature = key.sign(body)

    async def publisher(request):
        requested_paths.append(request.path)
        assert request.headers["Accept-Encoding"] == "identity"
        if not online:
            return web.Response(status=503)
        if request.path == "/plugins/index.sig":
            if mode == "redirect":
                return web.Response(status=307, headers={"Location": "/plugins/redirected.sig"})
            if mode == "oversized":
                response = web.StreamResponse()
                await response.prepare(request)
                await response.write(signature)
                await response.write(b"x")
                return response
            if mode == "encoded":
                return web.Response(body=signature, headers={"Content-Encoding": "gzip"})
        assets = {"index.sig": signature, "redirected.sig": signature, "index.json": body,
                  f"archives/{remote_bundle.digest}.zip": archive_bytes}
        if mode == "revoke_during_download" and request.path.startswith("/plugins/archives/"):
            publish(3, revoked=(remote_bundle.digest,))
        return web.Response(body=assets[request.match_info["path"]])

    upstream = web.Application()
    upstream.router.add_get("/plugins/{path:.+}", publisher)
    serve, ca_file = remote_catalogue_tls
    base = await serve(upstream)
    monkeypatch.setattr(settings, "PLUGIN_CATALOG_REMOTE_URL", base)
    admin = await _login(client, "PLUGIN_EDIT")
    index_path = "/api/plugins/catalog"
    remote_path = f"{index_path}/{remote_bundle.digest}"

    async def versions():
        result = await client.get(index_path, headers=admin)
        assert result.is_success, result.text
        return {record["manifest"]["version"] for record in result.json()}

    publish(1)
    assert await versions() == {"1.1.0"}
    assert not requested_paths

    run = native_runtime.subprocess.run

    def trust_test_ca(args, **kwargs):
        if args[1] == "plugin-remote-catalogue":
            kwargs["env"] = {**kwargs["env"], "SSL_CERT_FILE": str(ca_file)}
        return run(args, **kwargs)

    monkeypatch.setattr(native_runtime.subprocess, "run", trust_test_ca)
    signature = b"x" * 64
    assert await versions() == {"1.1.0"}
    publish(2)
    for mode in ("redirect", "oversized", "encoded"):
        requested_paths.clear()
        assert await versions() == {"1.1.0"}
        assert requested_paths == ["/plugins/index.sig"]
    mode = "normal"
    assert await versions() == {"1.0.0", "1.1.0"}
    watermark = tmp_path / ".remote" / sha256(base.encode() + public_key).hexdigest()
    accepted = signature + body
    assert watermark.read_bytes() == accepted
    publish(3, revoked=(remote_bundle.digest,), invalid_manifest=True)
    assert await versions() == {"1.0.0", "1.1.0"}
    assert watermark.read_bytes() == accepted
    publish(3, revoked=(remote_bundle.digest,), expired=True)
    assert await versions() == {"1.0.0", "1.1.0"}
    assert watermark.read_bytes() == accepted
    publish(2)
    assert (await client.get(remote_path, headers=admin)).content == content
    report = await _preview(client, admin, content)
    assert (await _install(client, admin, content, report)).is_success
    assert (await _change(client, admin, report, "activate")).json()["active"]
    archive_bytes = local
    assert (await client.get(remote_path, headers=admin)).status_code == 503
    archive_bytes = content

    online = False
    assert await versions() == {"1.0.0", "1.1.0"}
    clock = expiry + timedelta(seconds=1)
    assert await versions() == {"1.1.0"}
    assert (await client.get(remote_path, headers=admin)).status_code == 404
    clock = initial
    online = True

    mode = "revoke_during_download"
    assert (await client.get(remote_path, headers=admin)).status_code == 404
    mode = "normal"
    assert await versions() == {"1.1.0"}
    revoked_watermark = signature + body
    assert watermark.read_bytes() == revoked_watermark
    assert (await _change(client, admin, report, "activate")).json() == {"detail": "revoked"}
    from app.plugin.facade import refresh_catalogue_revocations

    online = False
    clock = expiry + timedelta(seconds=1)
    async with get_db_session():
        await refresh_catalogue_revocations()
    async with get_db_session():
        await refresh_catalogue_revocations()
    detail = (await client.get("/api/plugins/example.studio", headers=admin)).json()
    [release] = detail["releases"]
    assert release["installed"] and not release["selected"] and not release["active"]
    assert release["compatibility"] == "revoked"
    assert [event["operation"] for event in detail["events"]].count("revoked") == 1
    clock = initial
    online = True
    publish(2)
    assert await versions() == {"1.1.0"}
    publish(4)
    assert await versions() == {"1.1.0"}
    assert watermark.read_bytes() == revoked_watermark
    assert (await client.get(remote_path, headers=admin)).status_code == 404
    assert (await _change(client, admin, report, "remove")).is_success
    monkeypatch.setattr(settings, "PLUGIN_CATALOG_REMOTE_URL", "")
    monkeypatch.setattr(settings, "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY", "")
    assert (await _install(client, admin, content, report)).json() == {"detail": "revoked"}


@pytest.mark.asyncio
async def test_signed_data_template_can_be_imported_and_keeps_the_copy_after_removal(client, monkeypatch):
    from app.plugin import native_registry, service
    from plugins.sample.inventory import ROOT
    from plugins.sample.package import build

    key = Ed25519PrivateKey.generate()
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", {"sample": key.public_key().public_bytes_raw().hex()})
    monkeypatch.setattr(settings, "PLUGIN_EXECUTABLE_PUBLISHERS", [])
    monkeypatch.setattr(type(settings), "APP_VERSION", "0.2.0")
    archive = build(ROOT / "data", key)
    admin = await _login(client, "PLUGIN_EDIT", "DOCUMENT_EDIT")
    report = await _preview(client, admin, archive)
    uri = "/api/plugins/sample.data/templates/sample.data"
    assert report["compatibility"] == "supported"
    assert (await _install(client, admin, archive, report)).status_code == 200
    assert (await client.get(uri, headers=admin)).status_code == 404
    assert (await _change(client, admin, report, "activate")).status_code == 200
    async with get_db_session():
        await service.restore_executable_plugins()
    template = await client.get(uri, headers=admin)
    assert template.status_code == 200 and template.json()[0]["sku"] == "DEMO-001"
    owner = (await client.get("/api/auth/me", headers=admin)).json()["id"]
    imported = await client.post("/api/documents/import", headers={**admin, "X-Editorial-Profile-Version": "1"},
        files={"file": ("sample.data.json", template.content, "application/json")},
        data={"data": json.dumps({"owner_kind": "user", "owner_id": owner, "title": "Synthetic imported copy", "document_format": "data"})})
    assert imported.status_code == 201, imported.text
    fetch_archive = native_registry.archive

    async def deactivate_before_read(record, *, require_active):
        state = await service.change_state(record.code, record.version, "deactivate", service.host_identity())
        assert not state.active
        return await fetch_archive(record, require_active=require_active)

    with monkeypatch.context() as change:
        change.setattr(native_registry, "archive", deactivate_before_read)
        assert (await client.get(uri, headers=admin)).status_code == 404
    assert (await _change(client, admin, report, "remove")).status_code == 200
    assert (await client.get(uri, headers=admin)).status_code == 404
    copy = await client.get(f"/api/documents/{imported.json()['id']}/source", headers=admin)
    assert copy.status_code == 200 and copy.json() == template.json()


@pytest.mark.asyncio
async def test_declarative_plugin_lifecycle_preserves_local_service(client, bundle_factory, diagnostic_directory):
    archive = bundle_factory()
    assert (await client.get("/api/plugins")).status_code == 401
    reader = await _login(client, "PLUGIN_ACCESS")
    assert (await client.get("/api/plugins", headers=reader)).status_code == 200
    assert (await client.post("/api/plugins/preview", headers=reader, files=_upload(archive))).status_code == 403

    admin = await _login(client, "PLUGIN_EDIT", "SERVICE_EDIT")
    report = await _preview(client, admin, archive)
    assert report["compatibility"] == "supported"
    invalid = bundle_factory(preset_changes={"capabilities": ["rest.api", "other.api"]})
    rejected = await client.post("/api/plugins/preview", headers=admin, files=_upload(invalid))
    assert rejected.status_code == 422 and rejected.json()["detail"] == "invalid_bundle"
    rejected = await _install(client, admin, invalid, {**report, "digest": sha256(invalid).hexdigest()})
    assert rejected.status_code == 422 and rejected.json()["detail"] == "invalid_bundle"
    assert (await _install(client, admin, archive, {**report, "digest": "a" * 64})).status_code == 409
    for _ in range(2):
        installed = await _install(client, admin, archive, report)
        assert installed.status_code == 200, installed.text
        assert installed.json()["installed"] and not installed.json()["active"]
    collision = bundle_factory(code="synthetic-other")
    collision_report = await _preview(client, admin, collision)
    assert (await _install(client, admin, collision, collision_report)).json()["detail"] == "version_conflict"
    assert await _preset(client, admin) is None

    activated = await _change(client, admin, report, "activate")
    assert activated.status_code == 200 and activated.json()["active"], activated.text
    preset = await _preset(client, admin)
    assert preset and preset["catalog"]["plugin_code"] == "example.studio"
    copy = await client.post("/api/services", headers=admin, json={**preset, "label": "Local service name"})
    assert copy.status_code == 201, copy.text
    copy_id = copy.json()["id"]

    v2 = bundle_factory("2.0.0")
    v2_report = await _preview(client, admin, v2)
    assert (await _install(client, admin, v2, v2_report)).status_code == 200

    async with get_db_session() as db:
        await db.execute(text("""
            CREATE FUNCTION reject_fixture_activation() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN
                IF NEW.operation = 'activated' THEN
                    RAISE EXCEPTION 'synthetic interruption before the activation receipt';
                END IF;
                RETURN NEW;
            END
            $$
        """))
        await db.execute(text("""
            CREATE TRIGGER reject_fixture_activation BEFORE INSERT ON plugin_events
            FOR EACH ROW EXECUTE FUNCTION reject_fixture_activation()
        """))
    try:
        with pytest.raises(RuntimeError, match="synthetic interruption"):
            await _change(client, admin, v2_report, "activate")
    finally:
        async with get_db_session() as db:
            await db.execute(text("DROP TRIGGER reject_fixture_activation ON plugin_events"))
            await db.execute(text("DROP FUNCTION reject_fixture_activation()"))
    async with get_db_session() as db:
        selected = await db.scalar(select(PluginRelease.version).where(PluginRelease.active))
        assert selected == "1.0.0"
        selection_events = list(await db.scalars(select(PluginEvent.operation).order_by(PluginEvent.id)))
        assert selection_events == ["installed", "activated", "installed"]
    assert (await _preset(client, admin))["catalog"]["plugin_version"] == "1.0.0"
    [diagnostic] = [json.loads(path.read_text()) for path in diagnostic_directory.glob("update-*.json")]
    assert diagnostic["details"]["stage"] == "commit_selection"
    assert "synthetic interruption" in diagnostic["causes"][0]["message"]

    assert (await _change(client, admin, v2_report, "activate")).status_code == 200
    assert (await _preset(client, admin))["catalog"]["plugin_version"] == "2.0.0"
    v10 = bundle_factory("10.0.0")
    latest = await _preview(client, admin, v10)
    assert (await _install(client, admin, v10, latest)).status_code == 200
    [item] = (await client.get("/api/plugins", headers=admin)).json()
    assert item["manifest"]["version"] == "2.0.0"
    assert (await _change(client, admin, report, "activate")).status_code == 200
    assert (await _preset(client, admin))["catalog"]["plugin_version"] == "1.0.0"

    assert (await _change(client, admin, report, "remove")).status_code == 409
    assert (await _change(client, admin, report, "deactivate")).status_code == 200
    assert (await _change(client, admin, report, "remove")).status_code == 200
    assert await _preset(client, admin) is None
    stored = await client.get(f"/api/services/{copy_id}", headers=admin)
    assert stored.status_code == 200 and stored.json()["label"] == "Local service name"
    detail = (await client.get("/api/plugins/example.studio", headers=admin)).json()
    assert sum(event["operation"] == "installed" for event in detail["events"]) == 3
    assert [release["manifest"]["version"] for release in detail["releases"]] == ["10.0.0", "2.0.0", "1.0.0"]
    [item] = (await client.get("/api/plugins", headers=admin)).json()
    assert item["manifest"]["version"] == "10.0.0"


@pytest.mark.asyncio
async def test_force_is_bound_to_development_build_and_never_overrides_trust(client, bundle_factory, monkeypatch):
    admin = await _login(client, "PLUGIN_EDIT", "SERVICE_EDIT")
    archive = bundle_factory()
    monkeypatch.setattr(type(settings), "APP_VERSION", "feature/plugins")
    monkeypatch.setattr(settings, "APP_ENV", "pp")
    report = await _preview(client, admin, archive)
    assert report["compatibility"] == "host_version" and not report["can_force"]
    assert (await _install(client, admin, archive, report, force=True)).status_code == 403

    monkeypatch.setattr(settings, "APP_ENV", "dev")
    report = await _preview(client, admin, archive)
    assert report["can_force"]
    assert (await _install(client, admin, archive, report)).status_code == 409
    assert (await _install(client, admin, archive, report, force=True)).status_code == 200
    assert (await _change(client, admin, report, "activate")).status_code == 200
    assert await _preset(client, admin)

    monkeypatch.setattr(type(settings), "APP_BUILD_REVISION", "b" * 40)
    assert await _preset(client, admin) is None
    assert (await _change(client, admin, report, "activate")).status_code == 409
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", {})
    assert (await _install(client, admin, archive, report, force=True)).json()["detail"] == "untrusted_publisher"
