"""Contract tests for personal ChatGPT subscription attribution."""

from __future__ import annotations

import asyncio
from contextlib import contextmanager
from unittest.mock import AsyncMock
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import event, select
from sqlalchemy.ext.asyncio import AsyncSession

from app.llm import get_managed_runtime_credential, llm_provider_service, proxy_service
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.llm.provider_schemas import LLMProviderCreate, LLMProviderUpdate, ProviderCatalogConfigure
from app.llm.subscription_policy import (
    SubscriptionAccessError,
    enforce_subscription_access,
    ensure_subscription_confirmation,
    llm_execution_scope,
    route_subscription_provider,
)
from bridge.openai import codex_oauth
from app.work import Work, WorkCreate, work_service
from core.user import user_service
from core.user.models import User


def _provider(owner_id: int | None, *, catalog_code: str = "openai-codex") -> LLMProvider:
    return LLMProvider(
        name="ChatGPT test",
        catalog_code=catalog_code,
        provider_type="openai_codex",
        base_url="https://chatgpt.com/backend-api/codex",
        user_id=owner_id,
        is_active=True,
        subscription_acknowledged=True,
    )


async def _user(db: AsyncSession, suffix: str) -> User:
    user = User(
        email=f"subscription-{suffix}@example.test",
        hashed_password="not-used",
        display_name=f"Subscription {suffix}",
        is_active=True,
    )
    db.add(user)
    await db.commit()
    await db.refresh(user)
    return user


@pytest.mark.asyncio
async def test_non_subscription_provider_is_not_restricted(db: AsyncSession) -> None:
    del db
    assert (
        await enforce_subscription_access(
            _provider(None, catalog_code="openai-api"),
            work_id=None,
        )
        is None
    )


@pytest.mark.asyncio
@pytest.mark.parametrize("acknowledged", [False, None])
async def test_unacknowledged_subscription_is_denied_even_to_its_owner(
    db: AsyncSession, acknowledged: bool | None,
) -> None:
    owner = await _user(db, "owner")
    provider = _provider(owner.id)
    # None also covers a transient/legacy object without explicit confirmation.
    setattr(provider, "subscription_acknowledged", acknowledged)
    user_service.set_current_user(None)

    with llm_execution_scope(requester_user_id=owner.id):
        with pytest.raises(SubscriptionAccessError, match="confirmation"):
            await enforce_subscription_access(provider, work_id=None)


@pytest.mark.asyncio
@pytest.mark.parametrize(
    "entrypoint",
    ["chat", "chat_stream", "responses", "responses_stream", "compact",
     "runtime", "models", "catalog", "oauth"],
)
async def test_connected_subscription_cannot_be_used_after_confirmation_is_revoked(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch, entrypoint: str,
) -> None:
    owner = await _user(db, "owner")
    provider = await llm_provider_service.configure_catalog_provider(
        "openai-codex",
        ProviderCatalogConfigure(user_id=owner.id, subscription_acknowledged=True),
    )
    provider.oauth_credentials = "existing-encrypted-credentials"
    model = LLM(
        llm_provider_id=provider.id, code="confirmation-test", llm_name="gpt-test",
        label="Confirmation test",
    )
    db.add(model)
    await db.commit()
    await ensure_subscription_confirmation(provider)
    user_service.set_current_user(owner)
    await llm_provider_service.update_provider(
        provider.id, LLMProviderUpdate(subscription_acknowledged=False),
    )
    assert provider.is_active and provider.oauth_connected
    token = AsyncMock(side_effect=AssertionError("Upstream credentials must not be used"))
    monkeypatch.setattr(codex_oauth, "get_access_token", token)
    user_service.set_current_user(None)

    with llm_execution_scope(requester_user_id=owner.id):
        with pytest.raises(SubscriptionAccessError, match="confirmation"):
            if entrypoint == "runtime":
                await get_managed_runtime_credential("openai-codex")
            elif entrypoint == "models":
                await llm_provider_service.list_models(provider.id)
            elif entrypoint == "catalog":
                await llm_provider_service.list_catalog_resources("openai-codex", "chat")
            elif entrypoint == "oauth":
                await llm_provider_service.ensure_subscription_owner(provider)
            elif entrypoint.startswith("chat"):
                await proxy_service.proxy_chat_completion(
                    {"model": model.code, "messages": [], "stream": entrypoint.endswith("stream")},
                    work_id=None, llm_override=model, route_executor_model=False,
                )
            else:
                await proxy_service.proxy_responses(
                    {"model": model.code, "input": [], "stream": entrypoint.endswith("stream")},
                    work_id=None, llm_override=model, route_executor_model=False,
                    operation="compact" if entrypoint == "compact" else "create",
                )
    token.assert_not_awaited()


@pytest.mark.asyncio
async def test_confirmation_is_personal_and_checks_loaded_configuration_without_sql(
    db: AsyncSession,
) -> None:
    owner = await _user(db, "owner")
    other = await _user(db, "other")
    user_service.set_current_user(None)
    provider = await llm_provider_service.configure_catalog_provider(
        "openai-codex",
        ProviderCatalogConfigure(user_id=owner.id, subscription_acknowledged=True),
    )
    other_provider = await llm_provider_service.configure_catalog_provider(
        "openai-codex", ProviderCatalogConfigure(user_id=other.id, subscription_acknowledged=True),
    )
    statements: list[str] = []
    connection = await db.connection()

    def record_sql(_conn, _cursor, statement, _parameters, _context, _executemany):
        statements.append(statement)

    event.listen(connection.sync_connection, "before_cursor_execute", record_sql)
    try:
        await ensure_subscription_confirmation(provider)
        await ensure_subscription_confirmation(other_provider)
        assert not any("llm_providers" in statement.lower() for statement in statements)

        user_service.set_current_user(owner)
        await llm_provider_service.configure_catalog_provider(
            "openai-codex", ProviderCatalogConfigure(),
        )
        await ensure_subscription_confirmation(provider)
        await llm_provider_service.configure_catalog_provider(
            "openai-codex", ProviderCatalogConfigure(subscription_acknowledged=False),
        )
        statements.clear()
        with pytest.raises(SubscriptionAccessError, match="confirmation"):
            await ensure_subscription_confirmation(provider)
        await ensure_subscription_confirmation(other_provider)
        assert not any("llm_providers" in statement.lower() for statement in statements)
    finally:
        event.remove(connection.sync_connection, "before_cursor_execute", record_sql)


@pytest.mark.asyncio
async def test_single_user_fallback_never_applies_to_unlinked_messenger(
    db: AsyncSession,
) -> None:
    owner = await _user(db, "owner")
    user_service.set_current_user(None)

    assert await enforce_subscription_access(_provider(owner.id), work_id=None) == owner.id
    with llm_execution_scope(messenger_origin=True):
        with pytest.raises(SubscriptionAccessError, match="Messenger"):
            await enforce_subscription_access(_provider(owner.id), work_id=None)


@pytest.mark.asyncio
async def test_explicit_owner_is_allowed_and_other_user_is_denied(
    db: AsyncSession,
) -> None:
    owner = await _user(db, "owner")
    other = await _user(db, "other")
    user_service.set_current_user(None)

    with llm_execution_scope(requester_user_id=owner.id, messenger_origin=True):
        assert await enforce_subscription_access(_provider(owner.id), work_id=None) == owner.id
    with llm_execution_scope(requester_user_id=other.id, messenger_origin=True):
        with pytest.raises(SubscriptionAccessError, match="owner"):
            await enforce_subscription_access(_provider(owner.id), work_id=None)


@pytest.mark.asyncio
async def test_inactive_subscription_owner_is_denied(db: AsyncSession) -> None:
    owner = await _user(db, "inactive")
    owner.is_active = False
    await db.commit()
    user_service.set_current_user(None)

    with llm_execution_scope(requester_user_id=owner.id):
        with pytest.raises(SubscriptionAccessError, match="active"):
            await enforce_subscription_access(_provider(owner.id), work_id=None)


@pytest.mark.asyncio
async def test_work_children_inherit_the_durable_requester(db: AsyncSession) -> None:
    owner = await _user(db, "owner")
    parent = Work(label="Parent", requester_user_id=owner.id)
    db.add(parent)
    await db.commit()
    await db.refresh(parent)

    child = await work_service.create(WorkCreate(label="Child", parent_id=parent.id))

    assert child.requester_user_id == owner.id
    assert await enforce_subscription_access(_provider(owner.id), work_id=child.id) == owner.id


@pytest.mark.asyncio
async def test_chatgpt_configuration_requires_and_projects_an_active_owner(
    db: AsyncSession,
) -> None:
    owner = await _user(db, "owner")
    user_service.set_current_user(None)

    with pytest.raises(ValueError, match="owns"):
        await llm_provider_service.configure_catalog_provider(
            "openai-codex",
            ProviderCatalogConfigure(is_active=True),
        )

    provider = await llm_provider_service.configure_catalog_provider(
        "openai-codex",
        ProviderCatalogConfigure(is_active=True, user_id=owner.id, subscription_acknowledged=True),
    )
    user_service.set_current_user(owner)
    catalog = await llm_provider_service.get_provider_catalog()

    assert provider.user_id == owner.id
    assert provider.subscription_acknowledged is True
    connection = next(item.connection for item in catalog.items if item.code == "openai-codex")
    assert connection is not None
    assert connection.subscription_acknowledged is True
    assert catalog.active_user_count == 1
    assert [(item.id, item.label) for item in catalog.users] == [
        (owner.id, owner.display_name)
    ]

    other = await _user(db, "other")
    user_service.set_current_user(other)
    other_provider = await llm_provider_service.configure_catalog_provider(
        "openai-codex", ProviderCatalogConfigure(user_id=other.id),
    )
    assert other_provider.id != provider.id and not other_provider.subscription_acknowledged
    assert provider.subscription_acknowledged
    updated = await llm_provider_service.configure_catalog_provider(
        "openai-codex", ProviderCatalogConfigure(subscription_acknowledged=True),
    )
    assert updated.id == other_provider.id and updated.subscription_acknowledged
    with pytest.raises(ValueError, match="already has"):
        await llm_provider_service.update_provider(
            other_provider.id, LLMProviderUpdate(user_id=owner.id),
        )


@pytest.mark.asyncio
async def test_shared_model_routes_only_to_the_requesters_connection(db: AsyncSession) -> None:
    first = await _user(db, "first")
    second = await _user(db, "second")
    third = await _user(db, "third")
    user_service.set_current_user(None)
    template = await llm_provider_service.configure_catalog_provider(
        "openai-codex", ProviderCatalogConfigure(
            user_id=first.id, is_active=False, subscription_acknowledged=True,
        ),
    )
    second_connection = await llm_provider_service.configure_catalog_provider(
        "openai-codex", ProviderCatalogConfigure(user_id=second.id, subscription_acknowledged=True),
    )
    with llm_execution_scope(requester_user_id=second.id):
        selected, requester = await route_subscription_provider(template, work_id=None)
        assert (selected.id, requester) == (second_connection.id, second.id)
    with llm_execution_scope(requester_user_id=first.id), pytest.raises(SubscriptionAccessError, match="disabled"):
        await route_subscription_provider(template, work_id=None)
    with llm_execution_scope(requester_user_id=third.id), pytest.raises(SubscriptionAccessError, match="Connect"):
        await route_subscription_provider(template, work_id=None)
    with pytest.raises(SubscriptionAccessError, match="attributed"):
        await route_subscription_provider(template, work_id=None)


@pytest.mark.asyncio
@pytest.mark.parametrize("protocol", ["chat", "responses"])
async def test_shared_model_uses_and_records_the_requesters_physical_connection(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch, protocol: str,
) -> None:
    first = await _user(db, "first")
    second = await _user(db, "second")
    user_service.set_current_user(None)
    template = await llm_provider_service.configure_catalog_provider(
        "openai-codex", ProviderCatalogConfigure(user_id=first.id, subscription_acknowledged=True),
    )
    own = await llm_provider_service.configure_catalog_provider(
        "openai-codex", ProviderCatalogConfigure(user_id=second.id, subscription_acknowledged=True),
    )
    model = LLM(llm_provider_id=template.id, code="shared-gpt", label="Shared GPT", llm_name="gpt-synthetic")
    db.add(model)
    await db.commit()
    token = AsyncMock(return_value="synthetic-owner-token")
    monkeypatch.setattr(codex_oauth, "get_access_token", token)
    requests: list[httpx.Request] = []

    def upstream(request: httpx.Request) -> httpx.Response:
        if request.url.host == "models.dev":
            return httpx.Response(200, json={})
        assert request.url.host == "chatgpt.com"
        requests.append(request)
        return httpx.Response(200, headers={"Content-Type": "text/event-stream"}, content=(
            'data: {"type":"response.output_text.delta","output_index":0,"delta":"Synthetic reply"}\n\n'
            'data: {"type":"response.completed","response":{"id":"resp_synthetic","object":"response",'
            '"model":"gpt-synthetic","status":"completed","created_at":1234,"output":[{"type":"message",'
            '"id":"msg_synthetic","role":"assistant","status":"completed","content":[{"type":"output_text",'
            '"text":"Synthetic reply","annotations":[]}]}],"usage":{"input_tokens":8,"output_tokens":3,'
            '"total_tokens":11}}}\n\n'
        ))

    client_type = httpx.AsyncClient
    monkeypatch.setattr(httpx, "AsyncClient", lambda **kwargs: client_type(
        transport=httpx.MockTransport(upstream), **kwargs,
    ))
    with llm_execution_scope(requester_user_id=second.id):
        if protocol == "chat":
            result = await proxy_service.proxy_chat_completion(
                {"model": model.code, "messages": [{"role": "user", "content": "Synthetic question"}]},
                work_id=None, llm_override=model, route_executor_model=False,
            )
        else:
            result = await proxy_service.proxy_responses(
                {"model": model.code, "input": "Synthetic question"},
                work_id=None, llm_override=model, route_executor_model=False,
            )
    assert result.status_code == 200 and b"Synthetic reply" in result.body
    assert len(requests) == 1
    assert requests[0].headers["Authorization"] == "Bearer synthetic-owner-token"
    assert all(call.args[0] == own.id for call in token.await_args_list)
    assert token.await_count == 1
    recorded = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == model.id))).one()
    assert (recorded.provider_name, recorded.requester_user_id) == (own.name, second.id)


@pytest.mark.asyncio
async def test_personal_chatgpt_connections_are_isolated_over_http(client, monkeypatch) -> None:
    from core.database import get_db_session
    from main import app
    from tests.authorization_fixtures import grant_privileges

    async def login(browser: httpx.AsyncClient, credentials: dict[str, str]) -> dict[str, str]:
        response = await browser.post("/api/auth/login-json", json=credentials)
        assert response.status_code == 200
        return {"Authorization": f"Bearer {response.json()['access_token']}"}

    first = {"email": f"chatgpt-owner-{uuid4()}@example.com", "password": "synthetic-password-123"}
    second = {"email": f"chatgpt-user-{uuid4()}@example.com", "password": "synthetic-password-123"}
    assert (await client.post("/api/auth/register", json=first)).status_code == 201
    first_headers = await login(client, first)
    created = await client.post("/api/auth/users", json=second, headers=first_headers)
    assert created.status_code == 201
    second_id = created.json()["id"]
    async with get_db_session() as session:
        await grant_privileges(session, second_id, "LLM_MODEL_ACCESS")
    upstream = AsyncMock(side_effect=AssertionError("Foreign OAuth challenges must not reach OpenAI"))
    monkeypatch.setattr(codex_oauth, "start_device_login", upstream)
    async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url=client.base_url) as browser:
        second_headers = await login(browser, second)
        path = "/api/llm/me/chatgpt"
        assert (await browser.get(path, headers=second_headers)).json() is None
        payload = {"subscription_acknowledged": True}
        a = await client.put(path, headers=first_headers, json=payload)
        b = await browser.put(path, headers=second_headers, json=payload)
        assert a.status_code == b.status_code == 200, (a.text, b.text)
        assert a.json()["id"] != b.json()["id"]
        assert (await browser.put(path, headers=second_headers, json=payload)).json()["id"] == b.json()["id"]
        assert (await client.get(path, headers=first_headers)).json()["id"] == a.json()["id"]
        async with get_db_session() as session:
            await session.execute(
                LLMProvider.__table__.update().where(LLMProvider.id == b.json()["id"])
                .values(oauth_credentials="synthetic-stored-credential"),
            )
        admin_catalog = await client.get("/api/llm-providers/catalog", headers=first_headers)
        assert admin_catalog.status_code == 200
        chatgpt = next(item for item in admin_catalog.json()["items"] if item["code"] == "openai-codex")
        assert chatgpt["connection"]["id"] == a.json()["id"]
        assert [(row["user_id"], row["status"]) for row in chatgpt["chatgpt_connections"]] == [
            (a.json()["user_id"], "not_connected"), (second_id, "connected"),
        ]
        assert all(set(row) == {"provider_id", "user_id", "label", "status", "can_stage_oauth", "staging_acknowledged",
                                "is_active", "oauth_connected", "updated_at"}
                   for row in chatgpt["chatgpt_connections"])
        assert {user["id"] for user in admin_catalog.json()["users"]} == {a.json()["user_id"], second_id}
        models_catalog = await browser.get("/api/llm-providers/catalog", headers=second_headers)
        assert models_catalog.status_code == 200
        own_chatgpt = next(item for item in models_catalog.json()["items"] if item["code"] == "openai-codex")
        assert [row["user_id"] for row in own_chatgpt["chatgpt_connections"]] == [second_id]
        foreign = f"/api/llm-providers/{a.json()['id']}/oauth"
        assert (await browser.post(f"{foreign}/device", headers=second_headers)).status_code == 403
        assert (await browser.delete(foreign, headers=second_headers)).status_code == 403
        assert (await client.put(
            "/api/llm-providers/catalog/openai-codex", headers=first_headers,
            json={**payload, "user_id": b.json()["user_id"]},
        )).status_code == 403
        providers = "/api/llm-providers"
        create = {"name": "ChatGPT", "base_url": "https://synthetic.example", "catalog_code": "openai-codex", "user_id": None}
        assert (await browser.post(providers, headers=second_headers, json=create)).status_code == 403
        draft = await client.post(providers, headers=first_headers, json=create)
        assert draft.status_code == 201, draft.text
        draft_id = draft.json()["id"]
        assert draft.json()["user_id"] is None and not draft.json()["is_active"]
        draft_path = f"{providers}/{draft_id}"
        assert (await client.post(f"{draft_path}/oauth/device", headers=first_headers)).status_code == 422
        assert (await browser.post(f"{draft_path}/oauth/device", headers=second_headers)).status_code == 404
        upstream.assert_not_awaited()
        upstream.side_effect = None
        upstream.return_value = {
            "verification_uri": "https://synthetic.example/device", "user_code": "TEST-STAGE",
            "device_auth_id": "synthetic-stage", "interval": 5, "expires_in": 60,
        }
        assert (await client.put(draft_path, headers=first_headers, json=payload)).status_code == 200
        assert (await client.post(f"{draft_path}/oauth/device", headers=first_headers)).status_code == 200
        other_provider = f"{providers}/{b.json()['id']}"
        assert (await browser.put(other_provider, headers=second_headers, json={"is_active": False})).status_code == 403
        disabled = await client.put(other_provider, headers=first_headers, json={"is_active": False})
        assert disabled.status_code == 200 and not disabled.json()["is_active"] and disabled.json()["oauth_connected"]
        enabled = await client.put(other_provider, headers=first_headers, json={"is_active": True})
        assert enabled.status_code == 200 and enabled.json()["is_active"]
        assert (await client.post(f"{other_provider}/oauth/device", headers=first_headers)).status_code == 403
        assert (await browser.post(f"{foreign}/device", headers=second_headers,
                                   json={"on_behalf_of": a.json()["user_id"]})).status_code == 404
        assert (await client.post(f"{other_provider}/oauth/device", headers=first_headers,
                                  json={"on_behalf_of": a.json()["user_id"]})).status_code == 403
        assert (await client.post(f"{other_provider}/oauth/device", headers=first_headers,
                                  json={"on_behalf_of": second_id})).status_code == 200
        assert (await browser.put(draft_path, headers=second_headers, json={"user_id": second_id})).status_code == 403
        assert (await client.put(draft_path, headers=first_headers, json={"user_id": second_id})).status_code == 422
        limits = "/api/llm-providers/catalog/openai-codex/concurrency"
        assert (await browser.put(limits, headers=second_headers, json={"max_concurrent_calls": 1})).status_code == 403
        assert (await client.put(limits, headers=first_headers, json={"max_concurrent_calls": -1})).status_code == 422
        assert (await client.put(limits, headers=first_headers, json={"max_concurrent_calls": 1})).json() == {
            "max_concurrent_calls": 1,
        }
        a_id = a.json()["id"]
        async with get_db_session() as session:
            session.add(LLM(llm_provider_id=a_id, code="shared-remove", label="Shared model", llm_name="gpt-synthetic"))
            provider = await session.get(LLMProvider, a_id)
            provider.oauth_credentials = "synthetic-removed-credential"
            provider.oauth_device_challenge = {"digest": "synthetic-pending-challenge"}
        assert (await browser.delete(other_provider, headers=second_headers)).status_code == 403
        assert (await client.delete(f"/api/llm-providers/{a_id}", headers=first_headers)).status_code == 204
        assert (await client.get(path, headers=first_headers)).json() is None
        catalog = (await client.get("/api/llm-providers/catalog", headers=first_headers)).json()
        chatgpt = next(item for item in catalog["items"] if item["code"] == "openai-codex")
        assert chatgpt["connection"] is None
        assert chatgpt["chatgpt_max_concurrent_calls"] == 1
        assert {row["user_id"] for row in chatgpt["chatgpt_connections"]} == {second_id, None}
        assert any(row["provider_id"] == draft_id and row["user_id"] is None for row in chatgpt["chatgpt_connections"])
        async with get_db_session() as session:
            template = await session.get(LLMProvider, a_id)
            assert template.oauth_credentials is None and template.oauth_device_challenge is None
            assert await session.scalar(select(LLM.id).where(LLM.code == "shared-remove")) is not None
            with llm_execution_scope(requester_user_id=second_id):
                selected, _ = await route_subscription_provider(template, work_id=None)
                assert selected.id == b.json()["id"]
        assigned = await client.put(draft_path, headers=first_headers, json={"user_id": a.json()["user_id"]})
        assert assigned.status_code == 200 and assigned.json()["id"] == draft_id, assigned.text
        assert (await client.get(path, headers=first_headers)).json()["id"] == draft_id
        assert (await client.put(path, headers=first_headers, json=payload)).json()["id"] == draft_id
        async with get_db_session() as session:
            provider = await session.get(LLMProvider, draft_id)
            provider.oauth_credentials = "synthetic-unassigned-credential"
            provider.oauth_device_challenge = {"digest": "synthetic-pending-challenge"}
        unassigned = await client.put(draft_path, headers=first_headers, json={"user_id": None})
        assert unassigned.status_code == 200, unassigned.text
        new_draft = unassigned.json()
        assert new_draft["id"] != draft_id and new_draft["user_id"] is None
        assert new_draft["subscription_acknowledged"] and new_draft["oauth_connected"] and new_draft["is_active"]
        assert (await client.get(path, headers=first_headers)).json() is None
        async with get_db_session() as session:
            retired = await session.get(LLMProvider, draft_id)
            assert retired.oauth_credentials is None and retired.oauth_device_challenge is None
            session.add(LLM(llm_provider_id=b.json()["id"], code="shared-foreign", label="Shared foreign model", llm_name="gpt-synthetic"))
        assert (await client.delete(other_provider, headers=first_headers)).status_code == 204
        assert (await browser.get(path, headers=second_headers)).json() is None
        async with get_db_session() as session:
            assert await session.scalar(select(LLM.id).where(LLM.code == "shared-foreign")) is not None
        assert (await client.delete(f"{providers}/{new_draft['id']}", headers=first_headers)).status_code == 204
    assert upstream.await_count == 2
    upstream.assert_any_await(draft_id)
    upstream.assert_any_await(b.json()["id"], on_behalf_of=second_id)


@pytest.mark.asyncio
async def test_chatgpt_capacity_is_shared_between_physical_connections(committed_database, monkeypatch) -> None:
    from app.llm import provider_permits
    from app.llm.provider_capacity import configure_chatgpt_limit
    from core.database import get_db_session

    waiting = asyncio.Event()
    original_subscribe = provider_permits.subscribe

    @contextmanager
    def observe_capacity_wait(engine, queue_key):
        with original_subscribe(engine, queue_key) as event:
            waiting.set()
            yield event

    monkeypatch.setattr(provider_permits, "subscribe", observe_capacity_wait)
    monkeypatch.setattr(provider_permits, "uniform", lambda *_: 60)
    user_service.set_current_user(None)
    async with get_db_session() as session:
        first = await _user(session, "capacity-first")
        second = await _user(session, "capacity-second")
        a = await llm_provider_service.configure_catalog_provider(
            "openai-codex", ProviderCatalogConfigure(user_id=first.id, subscription_acknowledged=True),
        )
        b = await llm_provider_service.configure_catalog_provider(
            "openai-codex", ProviderCatalogConfigure(user_id=second.id, subscription_acknowledged=True),
        )
        await configure_chatgpt_limit(1)
        call = LLMCall(status="running")
        session.add(call)
        await session.flush()
        await provider_permits.lock_capacity(a.id, 0)
        await provider_permits.insert_permit(call.id, a.id, 0)
        await session.commit()

    async def contend() -> int:
        async with get_db_session():
            return (await provider_permits.lock_capacity(b.id, 0)).id

    second_account = asyncio.create_task(contend())
    try:
        await asyncio.wait_for(waiting.wait(), timeout=5)
        assert not second_account.done()
        async with get_db_session() as session:
            await provider_permits.release_permit(session, call.id)
        assert await asyncio.wait_for(second_account, timeout=5) == b.id
    finally:
        second_account.cancel()
        await asyncio.gather(second_account, return_exceptions=True)


@pytest.mark.asyncio
async def test_device_challenge_is_bound_to_its_connection_and_invalidated_on_disconnect(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch,
) -> None:
    first = await _user(db, "first")
    second = await _user(db, "second")
    user_service.set_current_user(None)
    a = await llm_provider_service.configure_catalog_provider(
        "openai-codex", ProviderCatalogConfigure(user_id=first.id, subscription_acknowledged=True),
    )
    b = await llm_provider_service.configure_catalog_provider(
        "openai-codex", ProviderCatalogConfigure(user_id=second.id, subscription_acknowledged=True),
    )
    requested: list[str] = []

    def upstream(request: httpx.Request) -> httpx.Response:
        requested.append(request.url.path)
        if request.url.path.endswith("/usercode"):
            return httpx.Response(200, json={"device_auth_id": "dev-a", "user_code": "TEST-A", "interval": 5})
        if request.url.path == "/api/accounts/deviceauth/token":
            return httpx.Response(200, json={"authorization_code": "synthetic-code", "code_verifier": "verifier"})
        return httpx.Response(200, json={"access_token": "synthetic-access-token", "refresh_token": "synthetic-refresh"})

    original_client = httpx.AsyncClient
    monkeypatch.setattr(httpx, "AsyncClient", lambda **kwargs: original_client(
        transport=httpx.MockTransport(upstream), **kwargs,
    ))
    await codex_oauth.start_device_login(a.id)
    with pytest.raises(codex_oauth.CodexOAuthError, match="expired"):
        await codex_oauth.poll_device_login(b.id, device_auth_id="dev-a", user_code="TEST-A")
    assert requested == ["/api/accounts/deviceauth/usercode"]
    result = await codex_oauth.poll_device_login(a.id, device_auth_id="dev-a", user_code="TEST-A")
    assert result["oauth_connected"] and a.oauth_connected and not b.oauth_connected
    await codex_oauth.start_device_login(a.id)
    await codex_oauth.disconnect(a.id)
    with pytest.raises(codex_oauth.CodexOAuthError, match="expired"):
        await codex_oauth.poll_device_login(a.id, device_auth_id="dev-a", user_code="TEST-A")
    assert not a.oauth_connected
    assert requested.count("/api/accounts/deviceauth/token") == 1

    user_service.set_current_user(first)
    staged = await llm_provider_service.create_provider(LLMProviderCreate(
        catalog_code="openai-codex", name="Stage", base_url="https://synthetic.example", subscription_acknowledged=True,
    ))
    assert staged.user_id is None and not staged.is_active and staged.can_stage_chatgpt_login(first.id)
    await codex_oauth.start_device_login(staged.id)
    user_service.set_current_user(second)
    with pytest.raises(codex_oauth.CodexOAuthError, match="expired"):
        await codex_oauth.poll_device_login(staged.id, device_auth_id="dev-a", user_code="TEST-A")
    user_service.set_current_user(first)
    await codex_oauth.poll_device_login(staged.id, device_auth_id="dev-a", user_code="TEST-A")
    assert staged.oauth_connected
    with pytest.raises(codex_oauth.CodexOAuthError) as denied:
        await codex_oauth.get_access_token(staged.id)
    assert denied.value.code == "codex_not_connected"
    assert await codex_oauth.get_quota_access_token(staged.id) == "synthetic-access-token"
    await llm_provider_service.delete_provider(a.id)
    assigned = await llm_provider_service.update_provider(staged.id, LLMProviderUpdate(user_id=first.id))
    assert assigned is not None and assigned.is_active and assigned.subscription_acknowledged
    assert await codex_oauth.get_access_token(assigned.id) == "synthetic-access-token"

    staged = await llm_provider_service.create_provider(LLMProviderCreate(
        catalog_code="openai-codex", name="Stage", base_url="https://synthetic.example", subscription_acknowledged=True,
    ))
    await codex_oauth.start_device_login(staged.id)
    await codex_oauth.poll_device_login(staged.id, device_auth_id="dev-a", user_code="TEST-A")
    user_service.set_current_user(second)
    await llm_provider_service.delete_provider(b.id)
    reassigned = await llm_provider_service.update_provider(staged.id, LLMProviderUpdate(user_id=second.id))
    assert reassigned is not None and reassigned.is_active and reassigned.subscription_acknowledged
    assert await codex_oauth.get_access_token(reassigned.id) == "synthetic-access-token"

    user_service.set_current_user(first)
    await codex_oauth.start_device_login(reassigned.id, on_behalf_of=second.id)
    third = await _user(db, "third")
    user_service.set_current_user(third)
    with pytest.raises(codex_oauth.CodexOAuthError, match="expired"):
        await codex_oauth.poll_device_login(reassigned.id, device_auth_id="dev-a", user_code="TEST-A", on_behalf_of=second.id)
    user_service.set_current_user(second)
    with pytest.raises(codex_oauth.CodexOAuthError, match="expired"):
        await codex_oauth.poll_device_login(reassigned.id, device_auth_id="dev-a", user_code="TEST-A")
    user_service.set_current_user(first)
    result = await codex_oauth.poll_device_login(
        reassigned.id, device_auth_id="dev-a", user_code="TEST-A", on_behalf_of=second.id,
    )
    assert result["oauth_connected"]
    with pytest.raises(SubscriptionAccessError):
        await enforce_subscription_access(reassigned, work_id=None)
    user_service.set_current_user(second)
    assert await enforce_subscription_access(reassigned, work_id=None) == second.id
    user_service.set_current_user(None)
