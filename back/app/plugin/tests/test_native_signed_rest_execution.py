"""Exercise a copied signed REST sheet through the ordinary agent MCP endpoint."""

from hashlib import sha256
import json

from aiohttp import web
from aiohttp.test_utils import TestServer
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from fastmcp import Client
from fastmcp.client.transports import StreamableHttpTransport
import pytest
from sqlalchemy import select

from app.agent.models import Agent, Title
from app.connection.models import Connection, ConnectionFunctionState, ConnectionParam, ServiceFunctionState
from app.mcp.models import AgentMcpToken
from app.services.models import Service
from core.authorize.models import Assignment, Privilege, Role
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password
from core.util.encryption import encrypt_value
from core.util.token_hash import hash_token
from plugins.sample.package import build

from .test_native_document_plugin import _NUMERIC_BUILD, _standalone


PLUGIN = "native.archive-rest-read"
PRESET = "synthetic-archives-read"
LOCAL = "synthetic-local-archives-read"
PASSWORD = "Synthetic-signed-rest-tool-password-63"


def _bundle(path, key, version, base):
    (path / "services").mkdir(parents=True)
    labels = {"en": "Synthetic archive REST", "fr": "Archives REST synthétiques"}
    (path / "manifest.json").write_text(json.dumps({
        "format_version": 1, "code": PLUGIN, "version": version,
        "label": labels, "description": labels,
        "minimum_galaris_version": "0.0.0", "maximum_galaris_version_exclusive": "999.0.0",
        "contributions": [{"family": "service_preset", "code": PRESET, "label": labels, "contract_version": 1}],
    }))
    (path / "services" / f"{PRESET}.yaml").write_text(json.dumps({
        "code": PRESET, "label": labels["en"], "capabilities": ["rest.api"],
        "catalog": {"version": version, "minimum_galaris_version": "0.0.0"},
        "rest_config": {"base_url": "${connection:url}", "auth": {"type": "bearer", "param": "token"},
                        "header_params": {"X-Archive-Tier": "tier"}, "max_response_bytes": 1024},
        "connection_schema": {"params": {"url": {"default": base}, "token": {"type": "password"},
                                         "tier": {"default": "original"}}},
    }))
    return build(path, key)


def _headers(token):
    return {"Authorization": f"Bearer {token}"}


def _mcp(native, name, token):
    transport = StreamableHttpTransport(str(native.base_url.join(f"/api/mcp/{name}")), headers=_headers(token))
    return Client(transport)


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed REST qualification requires packaged host metadata")
@pytest.mark.asyncio
async def test_copied_signed_service_executes_canonical_get_under_its_live_agent_connection(committed_database, tmp_path):
    publisher, index_key = Ed25519PrivateKey.generate(), Ed25519PrivateKey.generate()
    key = publisher.public_key().public_bytes_raw().hex()
    index_public_key = index_key.public_key().public_bytes_raw()
    origin = "https://catalogue.example.invalid/native-rest-read/"
    root = tmp_path / "plugin-catalogue"
    (root / ".remote").mkdir(parents=True)
    watermark = root / ".remote" / sha256(origin.encode() + index_public_key).hexdigest()
    environment = {"PLUGIN_CATALOG_DIRECTORY": str(root), "PLUGIN_CATALOG_REMOTE_URL": origin,
                   "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": index_public_key.hex()}
    agents, bearers, connections = {}, {}, {}
    calls = []

    async def upstream(request):
        auth = request.headers.get("Authorization", "")
        account = request.match_info.get("account")
        name = request.match_info.get("name")
        calls.append((request.method, request.path, auth, request.headers.get("X-Archive-Tier")))
        if name == "redirect":
            return web.Response(status=302, headers={"Location": "/never-follow"})
        if name == "large":
            return web.Response(text="x" * 1025)
        if name == "denied":
            return web.json_response({"reason": "synthetic provider limit"}, status=429, headers={"Retry-After": "2"})
        return web.json_response({"account": account, "labels": request.query.getall("label", []),
                                 "echo": {"auth": auth}}, headers={"Set-Cookie": "synthetic=unused", "X-Source-Token": auth})

    provider = web.Application()
    provider.router.add_get("/archives/{account}/{name}", upstream)
    provider.router.add_get("/never-follow", upstream)

    async with committed_database.begin() as writer:
        rights = list(await writer.scalars(select(Privilege).where(Privilege.code.in_(["PLUGIN_EDIT", "SERVICE_EDIT"]))))
        assert len(rights) == 2
        role = Role(code="synthetic-signed-rest-operator", privileges=rights)
        user = User(email="signed-rest-operator@example.com", hashed_password=encrypt_password(PASSWORD), is_active=True)
        title = Title(label="Synthetic Rest Agent", gender="X")
        writer.add_all([role, user, title])
        await writer.flush()
        writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
        for suffix in ("one", "two"):
            actor = Agent(code=f"signed-rest-agent-{suffix}", first_name="Synthetic", last_name=suffix,
                          title_id=title.id, user_id=user.id, agent_driver="internal")
            writer.add(actor)
            await writer.flush()
            agents[suffix] = (actor.id, actor.code)
            bearer = f"mcp_synthetic_fixture_{suffix}"
            bearers[suffix] = bearer
            writer.add(AgentMcpToken(agent_id=actor.id, token_encrypted=encrypt_value(bearer), token_hash=hash_token(bearer)))
        hidden = "mcp_synthetic_fixture_hidden"
        writer.add(AgentMcpToken(agent_id=agents["one"][0], token_encrypted=encrypt_value(hidden),
                                 token_hash=hash_token(hidden), hidden=True))

    async with TestServer(provider) as endpoint, _standalone(settings.POSTGRES_DB, key, approved=False, environment=environment) as native:
        auth = await native.post("/api/auth/login-json", json={"email": "signed-rest-operator@example.com", "password": PASSWORD})
        assert auth.status_code == 200, auth.text
        admin = _headers(auth.json()["access_token"])

        async def change(operation, version, receipt):
            return await native.post(f"/api/plugins/{PLUGIN}/{version}/{operation}", headers=admin,
                                     json={"host_identity": receipt["host_identity"]})

        async def activate(bundle, version):
            upload = {"file": ("synthetic-rest.zip", bundle, "application/zip")}
            preview = await native.post("/api/plugins/preview", headers=admin, files=upload)
            assert preview.status_code == 200 and preview.json()["compatibility"] == "supported", preview.text
            confirmation = {name: preview.json()[name] for name in ("digest", "host_identity")}
            install = await native.post("/api/plugins/install", headers=admin, files=upload, data=confirmation)
            assert install.status_code == 200 and not install.json()["active"], install.text
            active = await change("activate", version, confirmation)
            assert active.status_code == 200 and active.json()["active"], active.text
            return confirmation

        async def listing():
            catalogue = await native.get("/api/services/catalog", headers=admin)
            assert catalogue.status_code == 200, catalogue.text
            return [entry["definition"] for entry in catalogue.json()["entries"] if entry["definition"]["code"] == PRESET]

        first = await activate(_bundle(tmp_path / "v1", publisher, "1.0.0", str(endpoint.make_url("/archives/bundled"))), "1.0.0")
        [preset] = await listing()
        assert preset["catalog"]["plugin_version"] == "1.0.0" and calls == []
        async with committed_database() as reader:
            assert await reader.scalar(select(Service).where(Service.code.in_([PRESET, LOCAL]))) is None
        initialize = {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}}
        assert (await native.post(f"/api/mcp/{agents['two'][1]}", headers=_headers(bearers["one"]), json=initialize)).status_code == 401
        assert (await native.post(f"/api/mcp/{agents['one'][1]}", headers=_headers(hidden), json=initialize)).status_code == 401

        async with _mcp(native, agents["one"][1], bearers["one"]) as client:
            assert not await client.list_tools()

        created = await native.post("/api/services", headers=admin, json={**preset, "code": LOCAL, "label": "Edited local archive"})
        assert created.status_code == 201, created.text
        service_id = created.json()["id"]
        async with committed_database.begin() as writer:
            assert await writer.scalar(select(Connection).where(Connection.service_id == service_id)) is None
            record = await writer.get(Service, service_id)
            record.global_params = {**record.global_params, "tier": {"value": "operator-imposed", "forced": True}}
            writer.add(ServiceFunctionState(service_id=service_id, function_name="rest_request", enabled=True, state="enabled"))
            for suffix in ("one", "two"):
                connection = Connection(service_id=service_id, agent_id=agents[suffix][0], active=True)
                writer.add(connection)
                await writer.flush()
                connections[suffix] = connection.id
                writer.add_all([ConnectionParam(connection_id=connection.id, param_name=name, param_value=value) for name, value in {
                    "url": str(endpoint.make_url(f"/archives/{suffix}")), "token": encrypt_value(f"synthetic-account-{suffix}"),
                    "tier": f"local-{suffix}",
                }.items()])
        assert calls == []

        async with (_mcp(native, agents["one"][1], bearers["one"]) as one,
                    _mcp(native, agents["two"][1], bearers["two"]) as two):
            [definition] = await one.list_tools()
            assert definition.name == "rest_request" and LOCAL in definition.description and PRESET not in definition.description

            async def call(client, path="status", **request):
                return await client.call_tool("rest_request", {"service_code": LOCAL, "request": {"path": path, **request}},
                                              raise_on_error=False)

            first_result = await call(one, params={"label": ["short", "été"]},
                                      headers={"Authorization": "Bearer caller-supplied", "X-Archive-Tier": "untrusted"})
            assert not first_result.is_error
            assert first_result.structured_content["body"] == {"account": "one", "labels": ["short", "été"],
                                                              "echo": {"auth": "Bearer [redacted]"}}
            assert first_result.structured_content["status_code"] == 200
            assert first_result.structured_content["headers"]["x-source-token"] == "Bearer [redacted]"
            assert "set-cookie" not in first_result.structured_content["headers"]
            assert calls == [("GET", "/archives/one/status", "Bearer synthetic-account-one", "operator-imposed")]
            second = await call(two)
            assert not second.is_error and second.structured_content["body"]["account"] == "two"
            assert calls[-1] == ("GET", "/archives/two/status", "Bearer synthetic-account-two", "operator-imposed")

            limited = await call(two, "denied")
            assert not limited.is_error and limited.structured_content["status_code"] == 429
            assert limited.structured_content["headers"]["retry-after"] == "2"
            redirected = await call(two, "redirect")
            assert not redirected.is_error and redirected.structured_content["status_code"] == 302
            assert redirected.structured_content["headers"]["location"] == "/never-follow"
            assert not any(path == "/never-follow" for _, path, *_ in calls)
            oversized = await call(two, "large")
            assert oversized.is_error and "size limit" in oversized.content[0].text

            before = len(calls)
            for fields in ({"method": "POST"}, {"json_body": None}, {"headers": {"Host": "elsewhere.invalid"}}):
                assert (await call(one, **fields)).is_error
            assert (await one.call_tool("rest_request", {"service_code": PRESET, "request": {}}, raise_on_error=False)).is_error
            assert (await one.call_tool("rest_request", {"service_code": LOCAL, "request": {},
                "connection_id": connections["two"]}, raise_on_error=False)).is_error
            assert len(calls) == before

            async with committed_database.begin() as writer:
                override = ConnectionFunctionState(connection_id=connections["one"], function_name="rest_request", enabled=False, state="ask")
                writer.add(override)
                await writer.flush()
                local_override = override.id
            rejected = await call(one)
            assert rejected.is_error and "requires approval" in rejected.content[0].text
            assert not await one.list_tools() and len(calls) == before
            async with committed_database.begin() as writer:
                override = await writer.get(ConnectionFunctionState, local_override)
                override.state = "disabled"
            assert (await call(one)).is_error and len(calls) == before
            async with committed_database.begin() as writer:
                override = await writer.get(ConnectionFunctionState, local_override)
                await writer.delete(override)
                account = await writer.get(Connection, connections["two"])
                account.active = False
            assert (await call(two)).is_error and len(calls) == before

            replacement = _bundle(tmp_path / "v2", publisher, "2.0.0", str(endpoint.make_url("/archives/replacement")))
            await activate(replacement, "2.0.0")
            [new_preset] = await listing()
            assert new_preset["catalog"]["plugin_version"] == "2.0.0"
            assert (await change("remove", "1.0.0", first)).status_code == 200
            body = json.dumps({"format_version": 1, "sequence": 1, "issued_at": "2021-01-01T00:00:00Z",
                "expires_at": "2021-01-02T00:00:00Z", "releases": [], "revoked": [sha256(replacement).hexdigest()]}).encode()
            pending = watermark.with_suffix(".pending")
            pending.write_bytes(index_key.sign(body) + body)
            pending.rename(watermark)
            assert not await listing() and len(calls) == before
            kept = await call(one)
            assert not kept.is_error and kept.structured_content["body"]["account"] == "one"
            assert len(calls) == before + 1 and calls[-1] == calls[0]

    async with committed_database() as reader:
        saved = await reader.get(Service, service_id)
        assert saved.catalog == preset["catalog"] and saved.catalog["plugin_version"] == "1.0.0"
        stored = list(await reader.scalars(select(Connection).where(Connection.service_id == service_id)))
        assert {account.id for account in stored} == set(connections.values())
        assert not any("bundled" in path or "replacement" in path for _, path, *_ in calls)
