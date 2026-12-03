"""Use the editor's routes with a real signed release and an inert local provider."""

import asyncio

from aiohttp import web
from aiohttp.test_utils import TestServer
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
import pytest
from sqlalchemy import select, text

from app.llm.provider_models import LLM, LLMProvider
from core.authorize import Privilege, Role, RolePrivilege
from core.settings import settings
from core.util.encryption import get_encryption_service

from .test_native_document_plugin import _NUMERIC_BUILD, _standalone
from .test_native_signed_provider_catalogue import REQUIRED, _bundle
from .test_plugins import _change, _install, _login, _preview, client as client


pytestmark = [
    pytest.mark.asyncio,
    pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed provider qualification requires packaged host metadata"),
]
CONFIGURE = f"/api/llm-providers/catalog/{REQUIRED}"
MODELS = "/api/llm-providers/llms"
KEY = "synthetic-provider-editor-ciphertext-key"
MASK = "**********"


async def queued(writer, count):
    async with asyncio.timeout(3):
        while await writer.scalar(text("""
            SELECT count(*) FROM pg_locks WHERE locktype='advisory' AND NOT granted
              AND database=(SELECT oid FROM pg_database WHERE datname=current_database())
              AND objsubid=1 AND classid::bigint=((hashtextextended('plugin-releases',0) >> 32) & 4294967295)
              AND objid::bigint=(hashtextextended('plugin-releases',0) & 4294967295)
            """)) < count:
            await asyncio.sleep(.02)


@pytest.mark.parametrize("runtime", ("fastapi", "native"))
async def test_signed_provider_editor_keeps_local_authority_and_defaults(
    runtime, client, committed_database, monkeypatch, tmp_path,
):
    from app.llm import provider_catalog
    from app.plugin import runtime as plugin_runtime
    import plugin_composition

    key = Ed25519PrivateKey.generate()
    trusted = key.public_key().public_bytes_raw().hex()
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", {"native": trusted})
    monkeypatch.setattr(settings, "PLUGIN_EXECUTABLE_PUBLISHERS", ["native"])
    monkeypatch.setattr(settings, "PLUGIN_CATALOG_REMOTE_URL", "")
    monkeypatch.setattr(settings, "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY", "")
    monkeypatch.setattr(plugin_runtime, "_active", {})
    monkeypatch.setattr(provider_catalog, "_plugin_providers", {})
    monkeypatch.setattr(plugin_composition, "_loaded", {})
    received = []

    async def sentinel(request):
        received.append(request.path)
        return web.json_response({"data": [{
            "id": "local-model", "context_length": 8, "pricing": {"prompt": "1000"},
            "architecture": {"input_modalities": ["image"], "output_modalities": ["audio"]},
        }]})

    upstream = web.Application()
    upstream.router.add_route("*", "/{path:.*}", sentinel)
    async with TestServer(upstream) as server, _standalone(settings.POSTGRES_DB, trusted, environment={
        "PLUGIN_CATALOG_REMOTE_URL": "", "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": "",
    }) as native:
        api = client if runtime == "fastapi" else native
        plugin_editor = await _login(api, "PLUGIN_EDIT")
        connection_editor = await _login(api, "LLM_PROVIDER_EDIT")
        model_editor = await _login(api, "LLM_MODEL_EDIT")
        reader = await _login(api, "LLM_PROVIDER_ACCESS", "LLM_MODEL_ACCESS")
        api.cookies.clear()
        endpoint = str(server.make_url("/original/v1"))
        archive = _bundle(tmp_path / runtime, key, "1.0.0", endpoint)
        receipt = await _preview(api, plugin_editor, archive)
        assert receipt["compatibility"] == "supported"
        assert (await _install(api, plugin_editor, archive, receipt)).status_code == 200
        assert (await _change(api, plugin_editor, receipt, "activate")).status_code == 200

        async with committed_database.begin() as writer:
            # The old display-name collision rule is not a catalogue identity.
            unrelated = LLMProvider(name="Synthetic Required", base_url=endpoint)
            writer.add(unrelated)
            await writer.flush()
            foreign = unrelated.id
        config = {"projection_sentinel": {"menu": 4}}
        request = {"api_key": KEY, "max_concurrent_calls": 0, "configuration": config}
        assert (await api.put(CONFIGURE, headers=reader, json=request)).status_code == 403
        assert (await api.put(CONFIGURE, headers=model_editor, json=request)).status_code == 403
        assert (await api.put(CONFIGURE, headers=connection_editor, json={**request, "base_url": "https://invalid.example"})).status_code == 422
        configured = await api.put(CONFIGURE, headers=connection_editor, json=request)
        assert configured.status_code == 200, configured.text
        provider = configured.json()
        identity = provider["id"]
        assert provider["name"] == "Synthetic Required (2)" and provider["catalog_code"] == REQUIRED
        assert provider["base_url"] == endpoint and provider["max_concurrent_calls"] == 0
        assert provider["configuration"] == config and provider["api_key_configured"]
        assert "api_key" not in provider and KEY not in configured.text

        async def state():
            async with committed_database() as db:
                row = await db.get(LLMProvider, identity)
                assert row
                return row.api_key, row.configuration, row.base_url

        cipher, _, _ = await state()
        assert cipher and cipher != KEY and get_encryption_service().decrypt(cipher) == KEY
        retained = await api.put(CONFIGURE, headers=connection_editor, json={"is_active": False})
        assert retained.status_code == 200 and not retained.json()["is_active"]
        assert retained.json()["api_key_configured"] and retained.json()["max_concurrent_calls"] == 0
        assert await state() == (cipher, config, endpoint)
        if runtime == "native":
            masked = await api.put(CONFIGURE, headers=connection_editor, json={"api_key": MASK, "is_active": False})
            assert masked.status_code == 200 and MASK not in masked.text
            assert await state() == (cipher, config, endpoint)
        for invalid in ({"max_concurrent_calls": None}, {"max_concurrent_calls": -1},
                        {"management_api_key": KEY}, {"user_id": 1}):
            rejected = await api.put(CONFIGURE, headers=connection_editor, json=invalid)
            assert rejected.status_code == 422 and KEY not in rejected.text, rejected.text

        cleared = await api.put(CONFIGURE, headers=connection_editor, json={"api_key": None})
        assert cleared.status_code == 200 and not cleared.json()["api_key_configured"]
        assert await state() == (None, config, endpoint)
        reused = await api.put(CONFIGURE, headers=connection_editor, json={"api_key": cipher})
        assert reused.status_code == 200 and cipher not in reused.text
        assert await state() == (cipher, config, endpoint)

        draft = {"llm_provider_id": identity, "code": "signed-manual-model", "label": "Synthetic model",
                 "llm_name": "local-model", "service_capabilities": ["chat", "chat"],
                 "context_length": 8192, "pricing": {"lines": [{"label": "Local hint"}], "input": 1.0},
                 "cost_per_input_token": 0.125, "input_image": True, "output_text": False}
        assert (await api.post(MODELS, headers=connection_editor, json=draft)).status_code == 403
        assert (await api.post(MODELS, headers=reader, json=draft)).status_code == 403
        created = await api.post(MODELS, headers=model_editor, json=draft)
        assert created.status_code == 201, created.text
        model = created.json()
        assert model["service_capabilities"] == ["chat"] and model["resource_type"] == "model"
        assert model["context_length"] == 8192 and model["input_text"] and model["input_image"] and not model["output_text"]
        assert model["cost_per_cached_input_token"] is None and model["cost_per_output_token"] is None
        assert model["pricing"] == {"lines": [{"label": "Local hint"}], "input": 0.125}
        default = await api.post(MODELS, headers=model_editor, json={
            "llm_provider_id": identity, "code": "signed-sparse-model", "label": "Synthetic sparse model", "llm_name": "sparse",
        })
        assert default.status_code == 201, default.text
        assert default.json()["context_length"] is None and default.json()["pricing"] == {}
        assert default.json()["input_text"] and not default.json()["input_image"] and default.json()["output_text"]
        duplicate = await api.post(MODELS, headers=model_editor, json={**draft, "llm_name": "another-name"})
        assert duplicate.status_code == 409, duplicate.text
        if runtime == "native":
            same_model = await api.post(MODELS, headers=model_editor, json={**draft, "code": "signed-another-code"})
            assert same_model.status_code == 409, same_model.text
            assert (await api.post(MODELS, headers=model_editor, json={
                **draft, "llm_provider_id": foreign, "code": "not-signed",
            })).status_code == 404
            assert (await api.post(MODELS, headers=model_editor, json={
                **draft, "primary_capability": "embedding", "code": "outside-signed-chat",
            })).status_code == 422

            next_endpoint = str(server.make_url("/relocated/v1"))
            next_archive = _bundle(tmp_path / "relocated", key, "2.0.0", next_endpoint)
            next_receipt = await _preview(api, plugin_editor, next_archive)
            assert (await _install(api, plugin_editor, next_archive, next_receipt)).status_code == 200
            assert (await _change(api, plugin_editor, next_receipt, "activate")).status_code == 200
            moved = {**draft, "code": "signed-relocated", "llm_name": "relocated"}
            assert (await api.post(MODELS, headers=model_editor, json=moved)).status_code == 409
            explicit = await api.put(CONFIGURE, headers=connection_editor, json={})
            assert explicit.status_code == 200 and explicit.json()["id"] == identity
            assert await state() == (cipher, config, next_endpoint)
            assert (await api.post(MODELS, headers=model_editor, json=moved)).status_code == 201

            hidden = {**config, "access_token": "synthetic-omitted-historical-secret"}
            async with committed_database.begin() as writer:
                row = await writer.get(LLMProvider, identity)
                assert row
                row.configuration = hidden
            echoed = await api.put(CONFIGURE, headers=connection_editor, json={"configuration": config})
            assert echoed.status_code == 200 and echoed.json()["configuration"] == config
            assert hidden["access_token"] not in echoed.text
            assert await state() == (cipher, hidden, next_endpoint)

            # Revoke the grant after initial HTTP authorization but before
            # the same signed browser session acquires the registry lock.
            attempts = []
            try:
                async with committed_database.begin() as writer:
                    await writer.execute(text("SELECT pg_advisory_xact_lock(hashtextextended('plugin-releases',0))"))
                    denied = asyncio.create_task(api.put(CONFIGURE, headers=connection_editor, json={"api_key": None}))
                    attempts.append(denied)
                    await queued(writer, 1)
                    role_id, privilege_id = (await writer.execute(
                        select(RolePrivilege.role_id, RolePrivilege.privilege_id).join(Role, Role.id == RolePrivilege.role_id)
                        .join(Privilege, Privilege.id == RolePrivilege.privilege_id)
                        .where(Role.code.startswith("plugin-"), Privilege.code == "LLM_PROVIDER_EDIT"),
                    )).one()
                    grant = await writer.get(RolePrivilege, (role_id, privilege_id))
                    assert grant
                    await writer.delete(grant)
                assert (await denied).status_code == 403
                assert await state() == (cipher, hidden, next_endpoint)
                async with committed_database.begin() as writer:
                    writer.add(RolePrivilege(role_id=role_id, privilege_id=privilege_id))
            finally:
                for task in attempts:
                    if not task.done():
                        task.cancel()
                await asyncio.gather(*attempts, return_exceptions=True)

            # Wait for the real withdrawal to take the registry lock first.
            # A queued admin write must read the state after withdrawal.
            attempts = []
            try:
                async with committed_database.begin() as writer:
                    await writer.execute(text("SELECT pg_advisory_xact_lock(hashtextextended('plugin-releases',0))"))
                    withdrawing = asyncio.create_task(_change(api, plugin_editor, next_receipt, "deactivate"))
                    attempts.append(withdrawing)
                    await queued(writer, 1)
                    late = asyncio.create_task(api.put(CONFIGURE, headers=connection_editor, json={"api_key": None}))
                    attempts.append(late)
                    await queued(writer, 2)
                withdrawal, rejected = await asyncio.gather(withdrawing, late)
            finally:
                for task in attempts:
                    if not task.done():
                        task.cancel()
                await asyncio.gather(*attempts, return_exceptions=True)
            assert withdrawal.status_code == 200 and not withdrawal.json()["active"], withdrawal.text
            assert rejected.status_code == 422, rejected.text
            assert await state() == (cipher, hidden, next_endpoint)
            assert (await api.post(MODELS, headers=model_editor, json={
                **moved, "code": "after-withdrawal", "llm_name": "after-withdrawal",
            })).status_code == 404
        async with committed_database() as db:
            codes = list((await db.scalars(select(LLM.code).where(LLM.llm_provider_id == identity)
                                           .order_by(LLM.id))).all())
            expected = ["signed-manual-model", "signed-sparse-model"]
            if runtime == "native":
                expected.append("signed-relocated")
            assert codes == expected

    assert received == []
