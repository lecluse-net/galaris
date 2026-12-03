"""Public model discovery exposes no credentials and admits the correct clients."""

from hashlib import sha256
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import update

from app.agent.models import Agent, Title
from app.llm import LLM, LLMProvider
from app.llm.tests.test_native_responses_gateway_tools import _authorization, _issue
from app.mcp.models import AgentMcpToken
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import UserToken
from main import app

PATH = "/api/llm/openai/models"


@pytest.mark.asyncio
async def test_openai_configured_models_preserve_live_client_access_and_minimal_metadata(
    inference_db, committed_database, monkeypatch,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    db = inference_db
    user, jwt = await _authorization(db)
    provider = LLMProvider(
        name="Synthetic model catalogue provider", base_url="http://127.0.0.1:49101/v1",
        api_key="fixture-unused-provider-secret", is_active=False,
    )
    prefix = f"synthetic-model-{uuid4().hex[:8]}"
    chat = LLM(provider=provider, code=f"{prefix}-chat", label="Synthetic catalogue A", llm_name="fake-chat",
               primary_capability="chat", service_capabilities=["chat"], context_length=1234)
    embedding = LLM(provider=provider, code=f"{prefix}-embed", label="Synthetic catalogue B", llm_name="fake-embed",
                    primary_capability="embedding", service_capabilities=["embedding"])
    title = Title(label="Synthetic catalogue agent", gender="X")
    db.add_all([chat, embedding, title])
    await db.flush()
    agent = Agent(user_id=user.id, title_id=title.id, code=f"{prefix}-agent", first_name="Synthetic", last_name="Catalogue")
    db.add(agent)
    await db.flush()
    hidden, regular = f"mcp_runtime_{uuid4().hex}", f"mcp_client_{uuid4().hex}"
    tokens = [AgentMcpToken(agent_id=agent.id, token_hash=sha256(token.encode()).hexdigest(),
                            token_encrypted="fixture-unused-token", enabled=True, hidden=is_hidden)
              for (token, is_hidden) in ((hidden, True), (regular, False))]
    db.add_all(tokens)
    await db.flush()
    managed_id, user_id, model_code, owner = tokens[0].id, user.id, chat.code, provider.name
    await db.commit()

    async with (
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        _standalone(settings.POSTGRES_DB) as native,
    ):
        personal = await _issue(legacy, jwt, "Synthetic configured model catalogue")
        for headers in (personal, {"Authorization": f"Bearer {hidden}"}):
            expected = await legacy.get(PATH, headers=headers)
            assert expected.status_code == 200, expected.text
            data = [item for item in expected.json()["data"] if item["id"].startswith(prefix)]
            assert data == [{"id": model_code, "object": "model", "created": 0, "owned_by": owner, "context_length": 1234}]
            current = await native.get(PATH, headers=headers)
            assert current.status_code == 200, current.text
            assert current.json() == expected.json()
            assert "fixture-unused-provider-secret" not in current.text and "49101" not in current.text
            assert current.headers["Cache-Control"] == "private, no-store"

        async def rejected(headers: dict[str, str]) -> None:
            expected = await legacy.get(PATH, headers=headers)
            current = await native.get(PATH, headers=headers)
            assert current.status_code == expected.status_code == 401
            assert current.headers["WWW-Authenticate"] == expected.headers["WWW-Authenticate"] == "Bearer"

        await rejected({"Authorization": f"Bearer {regular}"})
        await rejected({})
        async with committed_database.begin() as writer:
            await writer.execute(update(AgentMcpToken).where(AgentMcpToken.id == managed_id).values(enabled=False))
            await writer.execute(update(UserToken).where(UserToken.user_id == user_id).values(enabled=False))
        await rejected({"Authorization": f"Bearer {hidden}"})
        await rejected(personal)
