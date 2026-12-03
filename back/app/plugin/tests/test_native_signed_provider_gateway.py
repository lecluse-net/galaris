"""Exercise the normal provider configuration, model and Chat gateway routes."""

import json
from hashlib import sha256

from aiohttp import web
from aiohttp.test_utils import TestServer
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
import pytest
from sqlalchemy import select

from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from core.settings import settings

from .test_native_document_plugin import _NUMERIC_BUILD, _standalone
from .test_native_signed_provider_catalogue import REQUIRED, _bundle
from .test_plugins import _change, _install, _login, _preview, client as client


CHAT = "/api/llm/openai/chat/completions"
CONFIGURATION = f"/api/llm-providers/catalog/{REQUIRED}"
MODELS = "/api/llm-providers/llms"
MODEL = "synthetic-signed-upstream"
MODEL_CODE = "synthetic-signed-chat"
KEY = "synthetic-signed-chat-key"


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed gateway qualification requires packaged host metadata")
@pytest.mark.asyncio
@pytest.mark.parametrize("native_provisioning", [False, True], ids=["preconfigured", "standalone"])
async def test_native_signed_gateway_accepts_a_verified_profile_and_preserves_chat_receipts(
    client, committed_database, monkeypatch, tmp_path, native_provisioning,
):
    from app.llm import provider_catalog
    from app.plugin import runtime
    import plugin_composition

    key = Ed25519PrivateKey.generate()
    index_key = Ed25519PrivateKey.generate()
    trusted = key.public_key().public_bytes_raw().hex()
    index_public = index_key.public_key().public_bytes_raw()
    monkeypatch.setattr(settings, "PLUGIN_TRUSTED_PUBLISHERS", {"native": trusted})
    monkeypatch.setattr(settings, "PLUGIN_EXECUTABLE_PUBLISHERS", ["native"])
    monkeypatch.setattr(settings, "PLUGIN_CATALOG_REMOTE_URL", "")
    monkeypatch.setattr(settings, "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY", "")
    monkeypatch.setattr(runtime, "_active", {})
    monkeypatch.setattr(provider_catalog, "_plugin_providers", {})
    monkeypatch.setattr(plugin_composition, "_loaded", {})
    editor = await _login(client, "PLUGIN_EDIT", "LLM_PROVIDER_EDIT", "LLM_MODEL_EDIT", "LLM_API_ACCESS")
    received = []

    async def generation(request):
        payload = await request.json()
        received.append((request.headers.get("Authorization"), payload["model"], payload.get("stream", False)))
        base = {"id": "synthetic-signed-chat", "created": 1, "model": MODEL}
        usage = {"prompt_tokens": 12, "completion_tokens": 3, "total_tokens": 15}
        choices = [
            ("Synthetic answer", "length"),
            ("Synthetic alternative", "stop"),
        ]
        if not payload.get("stream", False):
            return web.json_response({**base, "object": "chat.completion", "usage": usage, "choices": [
                {"index": index, "message": {"role": "assistant", "content": text}, "finish_reason": reason}
                for index, (text, reason) in enumerate(choices)
            ]})
        chunks = [
            {"choices": [{"index": index, "delta": {"role": "assistant", "content": text}, "finish_reason": None}
                         for index, (text, _) in enumerate(choices)]},
            {"choices": [{"index": index, "delta": {}, "finish_reason": reason}
                         for index, (_, reason) in enumerate(choices)]},
            {"choices": [], "usage": usage},
        ]
        return web.Response(text="".join("data: " + json.dumps({**base, "object": "chat.completion.chunk", **chunk}) + "\n\n"
                                        for chunk in chunks) + "data: [DONE]\n\n", content_type="text/event-stream")

    async def models(_request):
        return web.json_response({"data": []})

    upstream = web.Application()
    upstream.router.add_post("/v1/chat/completions", generation)
    upstream.router.add_post("/relocated/v1/chat/completions", generation)
    upstream.router.add_get("/v1/models", models)
    async with TestServer(upstream) as server:
        catalogue = tmp_path / "catalogue"
        cache = catalogue / ".remote"
        cache.mkdir(parents=True)
        origin = str(server.make_url("/index/").with_scheme("https"))
        watermark = cache / sha256(origin.encode() + index_public).hexdigest()
        endpoint = str(server.make_url("/v1"))
        archive = _bundle(tmp_path / "provider", key, "1.0.0", endpoint)
        async with _standalone(settings.POSTGRES_DB, trusted, environment={
            "PLUGIN_CATALOG_DIRECTORY": str(catalogue), "PLUGIN_CATALOG_REMOTE_URL": origin,
            "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": index_public.hex(),
        }) as native:
            provision = native if native_provisioning else client
            report = await _preview(provision, editor, archive)
            assert report["compatibility"] == "supported"
            assert (await _install(provision, editor, archive, report)).status_code == 200
            active = await _change(provision, editor, report, "activate")
            assert active.status_code == 200 and active.json()["active"], active.text
            response = await native.get("/api/llm-providers/catalog", headers=editor)
            assert response.status_code == 200 and any(item["code"] == REQUIRED for item in response.json()["items"])
            configured = await provision.put(CONFIGURATION, headers=editor, json={"api_key": KEY})
            assert configured.status_code == 200 and configured.json()["api_key_configured"], configured.text
            assert KEY not in configured.text

            model = {"llm_provider_id": configured.json()["id"], "code": MODEL_CODE, "llm_name": MODEL,
                     "label": "Synthetic signed gateway"}
            created = await provision.post(MODELS, headers=editor, json=model)
            assert created.status_code == 201, created.text

            invalid = _bundle(tmp_path / "invalid", key, "2.0.0", endpoint + "?unsafe=archive-only")
            bad = await _preview(native, editor, invalid)
            assert (await _install(native, editor, invalid, bad)).status_code == 200
            refused = await _change(native, editor, bad, "activate")
            assert refused.status_code == 409 and refused.json() == {"detail": "activation_error"}
            assert received == []

            request = {"model": MODEL_CODE, "n": 2,
                "messages": [{"role": "user", "content": "Synthetic request"}],
            }
            replies = [await native.post(CHAT, headers=editor, json={**request, "stream": streaming})
                       for streaming in (True, False)]
            assert [reply.status_code for reply in replies] == [200, 200], [reply.text for reply in replies]
            assert replies[0].text.count("data: [DONE]") == 1
            assert all("Synthetic answer" in reply.text and "Synthetic alternative" in reply.text for reply in replies)
            assert replies[1].json()["choices"][0]["finish_reason"] == "length"

            # A correctly signed relocation is not authority to transport an
            # already configured key until the operator explicitly rebinds it.
            relocated = _bundle(tmp_path / "relocated", key, "3.0.0", str(server.make_url("/relocated/v1")))
            new = await _preview(native, editor, relocated)
            assert (await _install(native, editor, relocated, new)).status_code == 200
            assert (await _change(native, editor, new, "activate")).json()["active"]
            blocked = await native.post(CHAT, headers=editor, json=request)
            assert blocked.status_code == 502 and KEY not in blocked.text, blocked.text
            assert (await _change(native, editor, new, "deactivate")).status_code == 200
            withdrawn = await native.post(CHAT, headers=editor, json=request)
            assert withdrawn.status_code == 502 and KEY not in withdrawn.text, withdrawn.text
            assert (await _change(native, editor, report, "activate")).json()["active"]

            index = json.dumps({"format_version": 1, "sequence": 1, "issued_at": "2021-01-01T00:00:00Z",
                "expires_at": "2021-01-02T00:00:00Z", "releases": [], "revoked": [report["digest"]]}).encode()
            pending = watermark.with_suffix(".pending")
            pending.write_bytes(index_key.sign(index) + index)
            pending.rename(watermark)
            revoked = await native.post(CHAT, headers=editor, json=request)
            assert revoked.status_code == 502 and KEY not in revoked.text, revoked.text

    assert received == [(f"Bearer {KEY}", MODEL, True), (f"Bearer {KEY}", MODEL, False)]
    async with committed_database.begin() as writer:
        receipts = (await writer.scalars(select(LLMCall).where(LLMCall.llm_id == created.json()["id"]))).all()
        assert len(receipts) == 2
        assert all(receipt.status == "completed" and receipt.input_tokens == 12 for receipt in receipts)
        connection = await writer.get(LLMProvider, configured.json()["id"])
        persisted = await writer.get(LLM, created.json()["id"])
        assert connection is not None and connection.deleted_at is None and connection.is_active
        assert connection.base_url == endpoint and connection.api_key not in (None, KEY)
        assert persisted is not None and persisted.deleted_at is None and persisted.llm_provider_id == connection.id
