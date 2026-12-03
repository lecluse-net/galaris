"""The Services global-parameters editor preserves write-only values and serializes edits."""

import asyncio

import httpx
import pytest
from sqlalchemy import delete, select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.services import ServiceModel
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password
from core.util import decrypt_value, encrypt_value


@pytest.mark.asyncio
async def test_service_global_editor_preserves_secrets_and_serializes_like_the_owner(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "A synthetic Service editor passphrase 39"
    stored_secret, new_secret = "synthetic inherited original secret", "synthetic inherited replacement secret"
    ciphertext = encrypt_value(stored_secret)
    definition = {"params": {
        "credential": {"type": "password"}, "unset": {"type": "password"},
        "region": {"type": "string", "options": [{"value": "east"}, {"value": "west"}]},
        "quota": {"type": "integer"}, "enabled": {"type": "boolean"},
    }}
    initial = {
        "credential": {"value": ciphertext, "forced": False},
        "region": {"value": "east", "forced": False},
        "unknown_retired": {"value": "synthetic retained non-configurable entry", "forced": True},
    }
    async with committed_database.begin() as writer:
        privileges = {row.code: row for row in await writer.scalars(select(Privilege).where(Privilege.code.in_(
            ("SERVICE_ACCESS", "SERVICE_EDIT"),
        )))}
        roles = [Role(code=f"synthetic-global-write-{kind}", privileges=[privileges[priv]])
                 for kind, priv in (("reader", "SERVICE_ACCESS"), ("editor", "SERVICE_EDIT"))]
        users = [User(email=f"synthetic-global-write-{kind}@example.com", hashed_password=encrypt_password(password),
                      is_active=True, language="fr") for kind in ("reader", "editor")]
        copies = [ServiceModel(code=f"synthetic-global-write-{kind}", label=f"Synthetic globals {kind}",
                  connection_schema=definition, global_params=initial, can_disable=kind != "system")
                  for kind in ("rust", "oracle", "system")]
        writer.add_all([*roles, *users, *copies])
        await writer.flush()
        native_id, oracle_id, system_id = [record.id for record in copies]
        editor_role, editor_privilege = roles[1].id, privileges["SERVICE_EDIT"].id
        writer.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True)
                        for user, role in zip(users, roles, strict=True)])

    async def current(service_id: int) -> dict[str, object]:
        async with committed_database() as db:
            return (await db.scalars(select(ServiceModel.global_params).where(ServiceModel.id == service_id))).one()

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def token_for(kind: str) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={
                "email": f"synthetic-global-write-{kind}@example.com", "password": password,
            })
            assert signed.status_code == 200, signed.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        def endpoint(service_id: int) -> str:
            return f"/api/services/{service_id}/global-params"

        reader, editor = [await token_for(kind) for kind in ("reader", "editor")]
        native_url, oracle_url = endpoint(native_id), endpoint(oracle_id)

        async def same(params: dict[str, dict[str, object]], status: int) -> httpx.Response:
            rust = await native.put(native_url, headers=editor, json={"params": params})
            oracle = await legacy.put(oracle_url, headers=editor, json={"params": params})
            assert rust.status_code == oracle.status_code == status, (rust.text, oracle.text)
            assert all(value not in rust.text for value in (ciphertext, stored_secret, new_secret))
            if status == 200:
                assert rust.json()["service_id"] == native_id and oracle.json()["service_id"] == oracle_id
                assert rust.json()["params"] == oracle.json()["params"]
            else:
                assert rust.json() == oracle.json()
            return rust

        assert (await native.put(native_url, json={})).status_code == 401
        denied = await native.put(native_url, headers={**reader, "Content-Type": "application/json"}, content="{")
        assert denied.status_code == 403  # Authorization precedes body parsing.
        assert (await native.get(native_url, headers=reader)).status_code == 200
        assert (await native.put(endpoint(2**31 - 1), headers=editor, json={})).status_code == 404
        assert (await native.put(endpoint(system_id), headers=editor, json={})).status_code == 422
        assert await current(system_id) == initial

        forced = (await same({"credential": {"value": None, "forced": True},
                              "region": {"value": "west"}, "quota": {"value": "+١_٢"},
                              "enabled": {"value": "FALSE"}}, 200)).json()["params"]
        assert forced["credential"] == {"configured": True, "secret": True, "forced": True, "value": None}
        assert (await current(native_id))["credential"] == {"value": ciphertext, "forced": True}
        await same({"credential": {"value": "********", "forced": "false", "clear": 0}}, 200)
        before_rejection = await current(native_id)
        assert before_rejection == await current(oracle_id)
        assert before_rejection["credential"] == {"value": ciphertext, "forced": False}
        assert before_rejection["unknown_retired"] == initial["unknown_retired"]
        for invalid in (
            {"region": {"value": "north"}},
            {"unset": {"value": "********"}},
            {"quota": {"value": "1.0"}},
            {"enabled": {"value": "off"}},
            {"services.management_scope": {"value": "all"}},
            {"unconfigured": {"value": "discard this request"}},
        ):
            await same({"credential": {"clear": True}, **invalid}, 422)
            assert await current(native_id) == await current(oracle_id) == before_rejection

        updated = (await same({"credential": {"value": new_secret}}, 200)).json()["params"]
        assert updated["credential"]["value"] is None and updated["credential"]["configured"]
        for service_id in (native_id, oracle_id):
            saved = (await current(service_id))["credential"]
            assert isinstance(saved, dict)
            saved_value = saved["value"]
            assert isinstance(saved_value, str) and saved_value not in (new_secret, ciphertext)
            assert decrypt_value(saved_value) == new_secret
        removed = (await same({"credential": {"clear": True, "value": new_secret, "forced": True}}, 200)).json()["params"]
        assert removed["credential"] == {"configured": False, "secret": True, "forced": False, "value": None}
        assert await current(native_id) == await current(oracle_id)
        await same({"enabled": {"value": "   "}}, 200)
        assert (await current(native_id))["enabled"] == {"value": None, "forced": False}

        async def wait_on_owner_fence(replacement: dict[str, dict[str, object]]) -> asyncio.Task[httpx.Response]:
            waiting = asyncio.create_task(native.put(native_url, headers=editor, json={"params": replacement}))
            try:
                async with asyncio.timeout(10), committed_database() as probe:
                    while not await probe.scalar(text("""
                        SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype='advisory'
                            AND classid=147 AND objid=:service_id AND NOT granted)
                    """), {"service_id": native_id}):
                        assert not waiting.done(), "The HTTP update did not take the Service advisory lock"
                        await asyncio.sleep(.02)
            except BaseException:
                waiting.cancel()
                await asyncio.gather(waiting, return_exceptions=True)
                raise
            return waiting

        async with committed_database.begin() as first:
            await first.execute(text("SELECT pg_advisory_xact_lock(147,:service_id)"), {"service_id": native_id})
            saved = await first.get(ServiceModel, native_id, with_for_update=True)
            assert saved is not None
            waiting = await wait_on_owner_fence({"quota": {"value": "48"}})
            saved.global_params = {**saved.global_params, "region": {"value": "east", "forced": True}}
        assert (await waiting).status_code == 200
        combined = await current(native_id)
        assert combined["region"] == {"value": "east", "forced": True}
        assert combined["quota"] == {"value": "48", "forced": False}

        revocation_pid: asyncio.Future[int] = asyncio.get_running_loop().create_future()

        async def revoke_role() -> None:
            async with committed_database.begin() as roles:
                pid = await roles.scalar(text("SELECT pg_backend_pid()"))
                assert isinstance(pid, int)
                revocation_pid.set_result(pid)
                await roles.execute(delete(RolePrivilege).where(
                    RolePrivilege.role_id == editor_role, RolePrivilege.privilege_id == editor_privilege,
                ))

        async with asyncio.TaskGroup() as operations:
            async with committed_database.begin() as first:
                await first.execute(text("SELECT pg_advisory_xact_lock(147,:service_id)"), {"service_id": native_id})
                waiting = await wait_on_owner_fence({"quota": {"value": "99"}})
                revoking = operations.create_task(revoke_role())
                async with asyncio.timeout(10), committed_database() as probe:
                    pid = await revocation_pid
                    while not await probe.scalar(text("SELECT cardinality(pg_blocking_pids(:pid)) > 0"), {"pid": pid}):
                        assert not revoking.done(), "The admitted HTTP update did not hold its authorizing grant"
                        await asyncio.sleep(.02)
            assert (await waiting).status_code == 200
        assert (await current(native_id))["quota"] == {"value": "99", "forced": False}
        denied = await native.put(native_url, headers=editor, json={"params": {"quota": {"value": "1"}}})
        assert denied.status_code == 403
        assert (await current(native_id))["quota"] == {"value": "99", "forced": False}
