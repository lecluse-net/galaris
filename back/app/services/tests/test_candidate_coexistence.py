"""A Rust candidate reply belongs to one request and one agent."""

import json

import httpx
import pytest

from app.services.admin_candidates import resolve_prepared_candidate
from app.services.admin_contracts import AdministrationError
from core import settings
from core.util import get_encryption_service


@pytest.mark.asyncio
async def test_resolve_prepared_candidate_authenticates_the_agent_and_nonce(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(settings, "APP_HOST", "https://synthetic.invalid")
    encryption = get_encryption_service()
    reference = "a" * 43
    reply_nonce: str | None = None

    async def send(_client: httpx.AsyncClient, request: httpx.Request, **_kwargs: object) -> httpx.Response:
        assert request.headers["host"] == "synthetic.invalid"
        assert reference.encode() not in request.content
        proof = json.loads(encryption.decrypt(json.loads(request.content)))
        assert proof["purpose"] == "resolve-mcp-candidate-v1"
        assert proof["reference"] == reference
        response = encryption.encrypt(json.dumps({
            "purpose": "resolved-mcp-candidate-v1", "nonce": reply_nonce or proof["nonce"],
            "candidate": {
                "agent_id": 41,
                "definition": {"code": "synthetic", "label": "Synthetic",
                               "mcp_config": {"type": "http", "url": "https://service.invalid/"}},
            },
        }))
        return httpx.Response(200, json=response, request=request)

    monkeypatch.setattr(httpx.AsyncClient, "send", send)
    candidate = await resolve_prepared_candidate(reference, 41)
    assert candidate.definition.code == "synthetic"
    with pytest.raises(AdministrationError):
        await resolve_prepared_candidate(reference, 42)
    reply_nonce = "b" * 43
    with pytest.raises(AdministrationError):
        await resolve_prepared_candidate(reference, 41)
