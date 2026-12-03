"""The Service manager reads one safe definition/parameters snapshot at a time."""

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.connection import Connection
from app.services import ServiceModel
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password
from core.util import encrypt_value


@pytest.mark.asyncio
async def test_service_manager_index_detail_and_parameters_match_python_while_secrets_stay_write_only(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic services management password 27"
    secret_value = "synthetic-explicit-password-global"
    token = "synthetic-static-mcp-token"
    header = "synthetic-static-mcp-header"
    environment = "synthetic-static-mcp-env"
    default = "synthetic-old-password-default"
    encrypted = encrypt_value("synthetic-non-password-field-after-encryption")
    listener = "synthetic-listener-secret"
    messenger = "synthetic-meta-application-secret"
    stale = "synthetic-undeclared-global"
    concealed = (secret_value, token, header, environment, default, encrypted, listener, messenger, stale)
    async with committed_database.begin() as writer:
        privileges = {row.code: row for row in await writer.scalars(select(Privilege).where(Privilege.code.in_(
            ("SERVICE_ACCESS", "SERVICE_EDIT"),
        )))}
        reader = Role(code="synthetic-service-reader", privileges=[privileges["SERVICE_ACCESS"]])
        editor = Role(code="synthetic-service-editor", privileges=[privileges["SERVICE_EDIT"]])
        third = Role(code="synthetic-service-unrelated", privileges=[])
        accounts = [User(email=f"synthetic-service-{kind}@example.com", is_active=True, language="fr",
                         hashed_password=encrypt_password(password))
                    for kind in ("reader", "editor", "third")]
        title = Title(label="Synthetic Service management", gender="X")
        writer.add_all([reader, editor, third, title, *accounts])
        await writer.flush()
        reader_id, read_privilege_id = reader.id, privileges["SERVICE_ACCESS"].id
        writer.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True)
                        for user, role in zip(accounts, (reader, editor, third), strict=True)])
        # A privilege from another assigned but unselected role must not help.
        writer.add(Assignment(user_id=accounts[2].id, role_id=reader.id, is_default=False))
        custom = ServiceModel(
            code="synthetic-management-mcp", label="Synthetic MCP endpoint",
            mcp_config={
                "type": "http",
                "url": "http://127.0.0.1:8000/api/services/desktop-mcp/767939fa-28e1-4d18-964b-da453eec893d/mcp",
                "headers": {"X-Static": header, "X-Reference": "${connection:region}", "X-Empty": ""},
                "env": {"TOKEN": environment}, "auth": {"type": "bearer", "param": "credential", "token_static": token},
                "auth_mode_explicit": True,
            },
            listener_config={"url": "https://listener.example.test/", "token": listener, "connection_key": "endpoint"},
            connection_schema={"params": {
                "region": {"type": "string", "label": "Synthetic region", "options": [
                    {"value": "zone-a"}, {"value": "zone-b", "label": "Synthetic second zone"},
                ], "default": "zone-a"},
                "credential": {"type": "string", "default": default},
                "sealed": {"type": "string"},
                "unset": {"type": "password", "default": default},
                "blank": {"type": "string", "default": "default is not globally configured"},
            }},
            global_params={
                "region": {"value": "zone-b", "forced": True},
                "credential": {"value": secret_value, "forced": True},
                "sealed": {"value": encrypted, "forced": False},
                "unset": {"value": "", "forced": True},
                "unused": {"value": stale, "forced": True},
                "services.management_scope": {"value": stale, "forced": True},
            },
            task_config={"label": "Synthetic task template"},
        )
        secondary = ServiceModel(
            code="synthetic-management-protocols", label="Synthetic external protocols", can_disable=False,
            messenger_config={"service": "whatsapp", "settings": {
                "app_secret": messenger, "verify_token": "${connection:webhook_token}",
            }},
            mail_config={}, calendar_config=None, rest_config={"base_url": "https://records.example.test"},
            connection_schema={"params": {"webhook_token": {"type": "password"}}},
            global_params={"webhook_token": {"value": secret_value}},
        )
        writer.add_all([custom, secondary])
        await writer.flush()
        custom_id, secondary_id = custom.id, secondary.id
        agent = Agent(user_id=accounts[2].id, title_id=title.id, code="synthetic-service-manager-read-agent",
                      first_name="Synthetic", last_name="Account holder", agent_driver="internal")
        writer.add(agent)
        await writer.flush()
        writer.add_all([
            Connection(service_id=custom_id, agent_id=agent.id, active=True),
            Connection(service_id=custom_id, agent_id=agent.id, active=False, singleton_key=None),
        ])

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def token_for(kind: str) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={
                "email": f"synthetic-service-{kind}@example.com", "password": password,
            })
            assert signed.status_code == 200, signed.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        divergences: dict[str, list[str]] = {}

        async def same(path: str, headers: dict[str, str], status: int) -> httpx.Response:
            rust = await native.get(path, headers=headers)
            python = await legacy.get(path, headers=headers)
            assert rust.status_code == python.status_code == status, (rust.text, python.text)
            assert all(value not in rust.text for value in concealed)
            assert "set-cookie" not in rust.headers
            native_body, legacy_body = rust.json(), python.json()
            if isinstance(native_body, list) and isinstance(legacy_body, list):
                # Show mismatched Service codes and fields without recording values.
                keys = [row["code"] for row in native_body]
                if keys != [row["code"] for row in legacy_body]:
                    divergences[path] = ["ordering or membership differs"]
                else:
                    fields = [f"{actual['code']}.{field}" for actual, expected in zip(native_body, legacy_body, strict=True)
                              for field in sorted(actual.keys() | expected.keys())
                              if field not in actual or field not in expected or actual[field] != expected[field]]
                    if fields:
                        divergences[path] = fields
            elif native_body != legacy_body:
                assert native_body == legacy_body, path
            return rust

        reader_headers, editor_headers, third_headers = [await token_for(kind) for kind in ("reader", "editor", "third")]
        base = "/api/services"
        requested = (base, f"{base}/{custom_id}", f"{base}/{custom_id}/global-params")
        for path in requested:
            await same(path, third_headers, 403)
            assert (await native.get(path)).status_code == 401
        rows = (await same(base, reader_headers, 200)).json()
        by_id = {row["id"]: row for row in rows}
        assert [row["code"] for row in rows] == sorted(row["code"] for row in rows)
        assert by_id[custom_id]["connection_count"] == 2 and by_id[secondary_id]["connection_count"] == 0
        detail = (await same(requested[1], editor_headers, 200)).json()
        assert detail == {key: value for key, value in by_id[custom_id].items() if key != "connection_count"}
        assert detail["desktop_mcp_relay"] and detail["can_edit"] and detail["has_function_permissions"]
        assert detail["mcp_config"]["auth"]["token_static_configured"]
        assert detail["mcp_config"]["headers"] == {"X-Static": "********", "X-Reference": "${connection:region}", "X-Empty": ""}
        assert detail["mcp_config"]["env"] == {"TOKEN": "********"}
        assert detail["listener_config"] == {"url": "https://listener.example.test/", "connection_key": "endpoint", "token_configured": True}
        assert detail["connection_schema"]["params"]["credential"]["type"] == "password"
        assert detail["connection_schema"]["params"]["credential"]["default"] == ""
        globals_ = (await same(requested[2], reader_headers, 200)).json()["params"]
        assert globals_ == detail["global_params"]
        assert globals_["credential"] == {"configured": True, "secret": True, "forced": True, "value": None}
        assert globals_["sealed"] == {"configured": True, "secret": True, "forced": False, "value": None}
        assert globals_["unset"] == {"configured": False, "secret": True, "forced": False, "value": None}
        assert globals_["region"] == {"configured": True, "secret": False, "forced": True, "value": "zone-b"}
        assert not globals_["blank"]["configured"] and globals_["blank"]["value"] is None
        assert "unused" not in globals_ and "services.management_scope" not in globals_
        secondary_view = (await same(f"{base}/{secondary_id}", reader_headers, 200)).json()
        assert not secondary_view["can_edit"] and not secondary_view["can_disable"]
        assert secondary_view["messenger_config"]["settings"] == {
            "app_secret": "********", "verify_token": "${connection:webhook_token}",
        }
        assert "services.fileindexing" in secondary_view["global_params"]  # File indexing for Mail.
        assert "services.management_scope" in secondary_view["connection_schema"]["params"]
        await same(f"{base}/2147483647", reader_headers, 404)
        await same(f"{base}/2147483647/global-params", reader_headers, 404)
        assert (await native.get(f"{base}/not-an-id", headers=reader_headers)).status_code == 422

        # The registered GET must coexist with the existing POST and leave its
        # own SERVICE_EDIT gate and persistence untouched.
        draft = {"code": "synthetic-management-created", "label": "Synthetic created Service",
                 "capabilities": ["rest.api"], "rest_config": {"base_url": "https://created.example.test"}}
        assert (await native.post(base, headers=reader_headers, json=draft)).status_code == 403
        created = await native.post(base, headers=editor_headers, json=draft)
        assert created.status_code == 201, created.text
        await same(f"{base}/{created.json()['id']}", reader_headers, 200)

        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == reader_id, RolePrivilege.privilege_id == read_privilege_id,
            ))
        for path in requested:
            await same(path, reader_headers, 403)
        await same(requested[1], editor_headers, 200)
        assert not divergences
