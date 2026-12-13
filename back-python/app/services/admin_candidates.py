"""Encrypted, bounded human-prepared MCP candidates; never a durable vault."""

from __future__ import annotations

import json
import secrets
import time
from dataclasses import dataclass

from core.util import get_encryption_service

from .admin_contracts import AdministrationError, CandidateRequest, AdminServiceCreate
from .admin_network import origin


@dataclass(frozen=True)
class _Candidate:
    agent_id: int
    expires: float
    encrypted: str


_candidates: dict[str, _Candidate] = {}


def prepare_candidate(data: CandidateRequest) -> dict[str, object]:
    config = data.definition.mcp_config
    if config is None or config.type not in {"http", "sse"}:
        raise AdministrationError("configuration_invalid", "Only HTTP/SSE candidates are supported.")
    origin(config.url or "")
    if config.auth.url_param:
        raise AdministrationError("configuration_invalid", "Credentials in MCP URLs are prohibited.")
    validate_credential_schema(data.definition)
    definitions = data.definition.connection_schema.params if data.definition.connection_schema else {}
    if len(data.params) > 100 or any(name not in definitions for name in data.params):
        raise AdministrationError("configuration_invalid", "Unknown or excessive candidate parameters.")
    from app.connection.facade import validate_param_value

    for name, value in data.params.items():
        if value:
            validate_param_value(definitions[name].type, value)
    now = time.monotonic()
    for reference, item in list(_candidates.items()):
        if item.expires <= now:
            del _candidates[reference]
    if len(_candidates) >= 32:
        raise AdministrationError("conflict", "The candidate capacity is full; retry after expiry.")
    if len(data.model_dump_json().encode()) > 131072:
        raise AdministrationError("configuration_invalid", "Candidate exceeds the byte limit.")
    reference = secrets.token_urlsafe(32)
    _candidates[reference] = _Candidate(
        data.agent_id, now + 900,
        get_encryption_service().encrypt(data.model_dump_json()),
    )
    return {"reference": reference, "agent_id": data.agent_id, "expires_in_seconds": 900, "code": data.definition.code}


def validate_credential_schema(data: AdminServiceCreate) -> None:
    config = data.mcp_config
    if config is None:
        return
    definitions = data.connection_schema.params if data.connection_schema else {}
    names = [config.auth.password_param] if config.auth.type == "basic" else [config.auth.param] if config.auth.param else []
    if any(name not in definitions or definitions[name].type != "password" for name in names):
        raise AdministrationError("configuration_invalid", "Authentication parameters must be declared secret.")
    if any(param.type == "password" and f"${{connection:{name}}}" in (config.url or "")
           for name, param in definitions.items()):
        raise AdministrationError("configuration_invalid", "Secret references cannot appear in a URL.")


def resolve_candidate(reference: str, agent_id: int) -> CandidateRequest:
    item = _candidates.get(reference)
    if item is None or item.agent_id != agent_id or item.expires <= time.monotonic():
        raise AdministrationError("not_found", "Candidate reference is absent, expired or belongs to another agent.")
    return CandidateRequest.model_validate(json.loads(get_encryption_service().decrypt(item.encrypted)))


async def resolve_prepared_candidate(reference: str, agent_id: int) -> CandidateRequest:
    """Resolve local references and those issued by the Rust coexistence backend."""
    from urllib.parse import urlsplit

    import httpx
    from cryptography.fernet import InvalidToken
    from pydantic import BaseModel

    from core import settings

    if reference in _candidates:
        return resolve_candidate(reference, agent_id)

    unavailable = AdministrationError("not_found", "Candidate reference is absent, expired or belongs to another agent.")
    authority = urlsplit(settings.APP_HOST).netloc
    if not authority or "@" in authority or len(reference) != 43 or agent_id <= 0:
        raise unavailable

    class Reply(BaseModel):
        purpose: str
        nonce: str
        candidate: CandidateRequest

    nonce = secrets.token_urlsafe(32)
    encryption = get_encryption_service()
    proof = encryption.encrypt(json.dumps({
        "purpose": "resolve-mcp-candidate-v1", "issued": int(time.time()),
        "agent": agent_id, "reference": reference, "nonce": nonce,
    }))
    try:
        async with httpx.AsyncClient(
            base_url="http://rust-backend:8000", timeout=5, trust_env=False, follow_redirects=False,
        ) as client:
            response = await client.post(
                "/internal/services/mcp-candidates/resolve", json=proof, headers={"Host": authority},
            )
            response.raise_for_status()
        token: object = response.json()
        if not isinstance(token, str):
            raise unavailable
        reply = Reply.model_validate_json(encryption.decrypt(token))
        if (reply.purpose != "resolved-mcp-candidate-v1" or not secrets.compare_digest(reply.nonce, nonce)
                or reply.candidate.agent_id != agent_id):
            raise unavailable
    except (httpx.HTTPError, InvalidToken, ValueError, TypeError):
        raise unavailable from None
    return reply.candidate
