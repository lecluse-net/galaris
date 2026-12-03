"""Saving a local Service definition keeps existing credentials write-only."""

import copy

import httpx
import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.services import ServiceModel
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password
from core.util import decrypt_value, encrypt_value


@pytest.mark.asyncio
async def test_edit_service_from_ui_preserves_existing_envelopes_and_reopens_like_python(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "A synthetic Service definition editor password 37"
    secret_token = encrypt_value("synthetic saved MCP token")
    secret_header = encrypt_value("synthetic saved MCP header")
    secret_env = encrypt_value("synthetic saved MCP environment")
    secret_listener = encrypt_value("synthetic saved listener token")
    secret_global = encrypt_value("synthetic inherited Service credential")
    new_secret = "synthetic new MCP environment value"
    private = (secret_token, secret_header, secret_env, secret_listener, secret_global, new_secret)
    definitions = {"params": {
        "api_token": {"type": "password"}, "scope": {"type": "string", "default": "narrow"},
    }}
    mcp = {
        "type": "http", "url": "https://synthetic-tools.example.test/mcp",
        "auth": {"type": "bearer", "token_static": secret_token},
        "headers": {"Authorization": secret_header, "X-Profile": "${connection:scope}"},
        "env": {"MCP_TOKEN": secret_env},
    }
    listener = {"url": "https://synthetic-hooks.example.test/events", "connection_key": "scope", "token": secret_listener}
    rest = {"base_url": "https://synthetic-records.example.test/v1", "auth": {"type": "bearer", "param": "api_token"}}
    retained_task = {"label": "Synthetic retained Task"}
    initial = {
        "label": "Synthetic original Service", "description": "Synthetic original description",
        "capabilities": ["http.mcp", "rest.api", "webhook.listener", "future.extension"],
        "mcp_config": mcp, "rest_config": rest, "listener_config": listener,
        "connection_schema": definitions, "task_config": retained_task,
        "global_params": {"api_token": {"value": secret_global, "forced": True},
                          "scope": {"value": "existing configured scope", "forced": False}},
    }
    async with committed_database.begin() as writer:
        privileges = {row.code: row for row in await writer.scalars(select(Privilege).where(Privilege.code.in_(
            ("SERVICE_ACCESS", "SERVICE_EDIT"),
        )))}
        roles = [Role(code=f"synthetic-definition-{kind}", privileges=[privileges[priv]])
                 for kind, priv in (("reader", "SERVICE_ACCESS"), ("editor", "SERVICE_EDIT"))]
        users = [User(email=f"synthetic-definition-{kind}@example.com", is_active=True, language="fr",
                      hashed_password=encrypt_password(password)) for kind in ("reader", "editor")]
        records = [ServiceModel(code=f"synthetic-definition-{kind}", can_disable=kind != "system", **copy.deepcopy(initial))
                   for kind in ("rust", "python", "system")]
        writer.add_all([*roles, *users, *records])
        await writer.flush()
        native_id, oracle_id, system_id = [record.id for record in records]
        writer.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True)
                        for user, role in zip(users, roles, strict=True)])

    async def saved(service_id: int) -> dict[str, object]:
        async with committed_database() as db:
            record = await db.get(ServiceModel, service_id)
            assert record is not None
            return {field: getattr(record, field) for field in initial} | {"updated_at": record.updated_at}

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def token_for(kind: str) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={
                "email": f"synthetic-definition-{kind}@example.com", "password": password,
            })
            assert signed.status_code == 200, signed.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        def url(service_id: int) -> str:
            return f"/api/services/{service_id}"

        def projection(response: httpx.Response) -> dict[str, object]:
            return {key: value for key, value in response.json().items()
                    if key not in {"id", "code", "created_at", "updated_at"}}

        reader, editor = [await token_for(kind) for kind in ("reader", "editor")]

        async def same(body: dict[str, object], status: int) -> httpx.Response:
            reference = await legacy.put(url(oracle_id), headers=editor, json=body)
            assert reference.status_code == status, reference.text
            result = await native.put(url(native_id), headers=editor, json=body)
            assert result.status_code == status, result.text
            assert all(value not in result.text for value in private)
            if status == 200:
                assert projection(result) == projection(reference)
                assert (await native.get(url(native_id), headers=reader)).json() == result.json()
            else:
                assert result.json() == reference.json()
            return result

        # This is the ordinary editing form's full capabilities/schema payload.
        body = {
            "label": "Synthetic renamed Service", "description": "Edited in the synthetic catalogue",
            "capabilities": ["rest.api", " http.mcp ", "webhook.listener", "future.extension"],
            "mcp_config": {**mcp, "auth": {"type": "bearer"},
                           "headers": {"Authorization": "********", "X-Profile": "${connection:scope}"},
                           "env": {"MCP_TOKEN": "********"}},
            "rest_config": rest,
            "listener_config": {**listener, "token": "********"},
            "mail_config": None, "calendar_config": None, "file_share_config": None, "messenger_config": None,
            "task_config": retained_task,
            "connection_schema": {"params": {**definitions["params"], "new_tag": {"default": "fresh label"}}},
        }
        expected = (await same(body, 200)).json()
        assert expected["capabilities"] == ["rest.api", "http.mcp", "webhook.listener", "future.extension"]
        assert expected["listener_config"]["token_configured"]
        assert expected["mcp_config"]["auth"]["token_static_configured"]
        assert expected["global_params"]["new_tag"]["value"] == "fresh label"
        after = await saved(native_id)
        oracle = await saved(oracle_id)
        assert {k: v for k, v in after.items() if k != "updated_at"} == {k: v for k, v in oracle.items() if k != "updated_at"}
        assert after["mcp_config"]["auth"]["token_static"] == secret_token
        assert after["mcp_config"]["headers"]["Authorization"] == secret_header
        assert after["mcp_config"]["env"]["MCP_TOKEN"] == secret_env
        assert after["listener_config"]["token"] == secret_listener
        assert after["global_params"]["api_token"] == {"value": secret_global, "forced": True}

        assert (await native.put(url(native_id), json={})).status_code == 401
        assert (await native.put(url(native_id), headers=reader, json={})).status_code == 403
        assert (await native.put(url(system_id), headers=editor, json={})).status_code == 403
        assert (await native.put(url(2**31 - 1), headers=editor, json={})).status_code == 404
        await same({"connection_schema": {"params": {"api_token": {"type": "string"}}}}, 422)
        await same({"connection_schema": {"params": {"api_token": {"type": "password", "default": "reject default"}}}}, 422)
        await same({"mcp_config": {**body["mcp_config"], "auth": {"type": "none"}}}, 422)
        await same({"mcp_config": {**body["mcp_config"], "headers": {"X-Unknown-Secret": "********"}}}, 422)
        for unsupported in (
            {"mcp_config": {**body["mcp_config"], "auth": {"type": "none"}}, "expected_mcp_auth_type": "bearer"},
            {"mail_config": {}},
        ):
            refused = await native.put(url(native_id), headers=editor, json={"label": "Must not be written", **unsupported})
            assert refused.status_code == 501, refused.text
        assert await saved(native_id) == after

        updated = (await same({"label": None, "description": None, "task_config": None, "listener_config": None}, 200)).json()
        assert updated["label"] == expected["label"] and updated["description"] == expected["description"]
        assert updated["listener_config"] is None and updated["task_config"] is None
        assert updated["capabilities"] == ["http.mcp", "rest.api", "future.extension"]
        replaced = (await same({"mcp_config": {**body["mcp_config"], "env": {"MCP_TOKEN": new_secret}}}, 200)).json()
        assert replaced["mcp_config"]["env"]["MCP_TOKEN"] == "********"
        updated_secret = (await saved(native_id))["mcp_config"]["env"]["MCP_TOKEN"]
        assert updated_secret not in (secret_env, new_secret) and decrypt_value(updated_secret) == new_secret
