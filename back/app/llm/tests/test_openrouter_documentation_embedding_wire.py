"""Provider oracle for the installed embedding used by documentation search."""

import asyncio
import hashlib
import json

import pytest
from aiohttp import web
from sqlalchemy import select

from app.llm import EmbeddingError, LLM, LLMProvider, configured_embedding_model
from app.llm.models import LLMCall
from core.util import get_encryption_service


MODEL = "qwen/qwen3-embedding-4b"
KEY = "synthetic-documentation-embedding-key"


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["vector", "inactive", "rejected", "malformed"])
async def test_bootstrap_query_embedding_provider_contract(inference_db, unused_tcp_port, outcome):
    db = inference_db
    provider = (await db.scalars(select(LLMProvider).where(LLMProvider.catalog_code == "openrouter"))).one()
    resource = (await db.scalars(select(LLM).where(LLM.llm_name == MODEL, LLM.llm_provider_id == provider.id))).one()
    assert resource.primary_capability == "embedding"
    provider.is_active = outcome != "inactive"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/api/v1/"
    provider.api_key = get_encryption_service().encrypt(KEY)
    await db.commit()
    calls = []

    async def upstream(request):
        calls.append((request.path, request.headers["Authorization"], await request.json()))
        if outcome == "rejected":
            return web.json_response({"error": {"message": "Synthetic provider refusal"}}, status=503)
        vector = [] if outcome == "malformed" else [.3, -.75, .2]
        return web.json_response({
            "object": "list", "model": MODEL, "data": [{"index": 0, "object": "embedding", "embedding": vector}],
            "usage": {"prompt_tokens": 4, "total_tokens": 4},
        })

    server = web.Application()
    server.router.add_post("/{path:.*}", upstream)
    runner = web.AppRunner(server)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(10):
            configured = await configured_embedding_model()
            if outcome == "inactive":
                assert configured is None and not calls
                return
            assert configured is not None
            expected_identity = {"contract": 1, "provider_id": provider.id, "provider_type": "openai_compatible",
                                 "base_url": provider.base_url.rstrip("/"), "model_code": resource.code,
                                 "model_name": MODEL}
            fingerprint = hashlib.sha256(json.dumps(
                expected_identity, ensure_ascii=True, sort_keys=True, separators=(",", ":"),
            ).encode()).hexdigest()
            assert configured.key == fingerprint
            if outcome in {"rejected", "malformed"}:
                with pytest.raises(EmbeddingError):
                    await configured.embed(["  métier à tisser  "])
            else:
                assert await configured.embed(["  métier à tisser  "]) == [[.3, -.75, .2]]
        assert calls == [("/api/v1/embeddings", f"Bearer {KEY}", {"model": MODEL, "input": ["métier à tisser"]})]
        # Unlike the user-facing profile embeddings endpoint, a documentation
        # query is part of the surrounding governed read, not an llm_calls row.
        assert (await db.scalars(select(LLMCall).where(LLMCall.llm_id == resource.id))).first() is None
    finally:
        await runner.cleanup()
