"""Mounted standalone Params writes on isolated PostgreSQL with protected values."""

import asyncio
from pathlib import Path
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select, text

from core.authorize.models import Assignment, Privilege, Role, RolePrivilege
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.params.consts import Params
from core.params.models import Param
from core.params.native_mutation_catalog import render_native_mutation_catalog
from core.params.params_service import prompt_default_digest
from core.settings import settings
from core.user.auth_service import create_access_token
from core.user.models import User
from core.util import decrypt_value, encrypt_value


_CHANGE_CHANNEL = "galaris_params_changed"


def test_native_mutation_catalogue_retains_authoritative_validation_and_defaults():
    path = Path(__file__).resolve().parents[1] / "native_mutation_catalog.json"
    assert path.read_text(encoding="utf-8") == render_native_mutation_catalog()


async def _writer(factory, *codes):
    unique = uuid4().hex
    async with factory.begin() as session:
        privileges = {p.code: p for p in await session.scalars(
            select(Privilege).where(Privilege.code.in_(codes)),
        )}
        assert privileges.keys() == set(codes)
        role = Role(code=f"params-writer-{unique}", privileges=list(privileges.values()))
        user = User(email=f"params-writer-{unique}@example.test", is_active=True, hashed_password="unused")
        session.add_all((role, user))
        await session.flush()
        assignment = Assignment(user_id=user.id, role_id=role.id, is_default=True)
        session.add(assignment)
        await session.flush()
        token = create_access_token({"user_id": user.id, "sub": user.email, "role_id": role.id})
        return {"Authorization": f"Bearer {token}"}, role.id, {p.code: p.id for p in privileges.values()}


@pytest.mark.asyncio
async def test_chat_push_contact_preference_can_be_saved_and_reopened(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    editor, _, _ = await _writer(committed_database, "MESSAGING_CONFIG_EDIT")
    reader, _, _ = await _writer(committed_database, "MESSAGING_CONFIG_ACCESS")
    unrelated, _, _ = await _writer(committed_database, "PARAMS_EDIT")
    name = Params.WEB_PUSH_VAPID_SUBJECT
    before = "mailto:prior-contact@example.test"
    secret_name = Params.MESSENGER_WHATSAPP_VERIFY_TOKEN
    secret = "synthetic-masked-chat-preference"
    path = f"/api/params/{name}"
    async with committed_database.begin() as writer:
        stored = await writer.get(Param, secret_name)
        assert stored is not None
        stored.value = encrypt_value(secret)
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        sample = {"value": "mailto:wrong-domain@example.test"}
        assert (await native.put(path, json=sample)).status_code == 401
        assert (await native.put(path, headers=reader, json=sample)).status_code == 403
        denied = await native.put(path, headers=unrelated, json=sample)
        assert denied.status_code == 403 and denied.json() == {"detail": "Missing parameter domain privilege"}
        assert (await native.put(f"/api/params/{Params.WEB_PUSH_VAPID_KEYS}", headers=editor, json=sample)).status_code == 404

        assert (await legacy.put(path, headers=editor, json={"value": before})).status_code == 200
        for invalid in ("", "http://example.test", "mailto:a@", "mailto:a@b?subject=wrong",
                        "https://not-public@example.test/contact", "https://example.test／wrong", "mailto:a\n@b"):
            expected = await legacy.put(path, headers=editor, json={"value": invalid})
            refused = await native.put(path, headers=editor, json={"value": invalid})
            assert expected.status_code == refused.status_code == 422
        async with committed_database() as verify:
            assert await verify.scalar(select(Param.value).where(Param.name == name)) == before

        for raw, value in [
            ("  mailto:synthetic-push@example.test  ", "mailto:synthetic-push@example.test"),
            ("HTTPS://example.test/contact?topic=push#help", "HTTPS://example.test/contact?topic=push#help"),
            (None, "mailto:admin@localhost"),
        ]:
            body = {"value": raw}
            expected = await legacy.put(path, headers=editor, json=body)
            assert expected.status_code == 200 and expected.json()["value"] == value
            # Start the Rust mutation from a different durable value so it
            # cannot pass simply by projecting the oracle's previous write.
            assert (await legacy.put(path, headers=editor, json={"value": before})).status_code == 200
            actual = await native.put(path, headers=editor, json=body)
            assert actual.status_code == 200, actual.text
            assert actual.json() == expected.json()
            async with committed_database() as verify:
                assert await verify.scalar(select(Param.value).where(Param.name == name)) == value

        reopened = await native.get("/api/params", headers=reader)
        assert reopened.status_code == 200
        items = {row["name"]: row for row in reopened.json()["params"]}
        assert items[name] == {key: value for key, value in actual.json().items() if key != "status"}
        assert items[secret_name]["secret"] is True and items[secret_name]["configured"] is True
        assert items[secret_name]["value"] is None and secret not in reopened.text
        assert Params.WEB_PUSH_VAPID_KEYS not in items


@pytest.mark.asyncio
async def test_native_params_writes_validate_preserve_and_publish_committed_values(committed_database):
    headers, _, _ = await _writer(
        committed_database, "PARAMS_EDIT", "LANGUAGE_CONFIG_EDIT", "LOG_CONFIG_EDIT",
        "DREAM_EDIT", "MEMORY_CONFIG_EDIT", "MESSAGING_CONFIG_EDIT", "GOAL_CONFIG_EDIT",
    )
    read_only, _, _ = await _writer(committed_database, "PARAMS_ACCESS")
    other_domain, _, _ = await _writer(committed_database, "LOG_CONFIG_EDIT")
    prompt_name = Params.AI_TOPIC_CONTINUITY_SYSTEM_PROMPT
    secret_name = Params.LOGFIRE_TOKEN
    secret = "synthetic-configuration-must-not-leak"
    async with committed_database.begin() as session:
        prompt = await session.get(Param, prompt_name)
        assert prompt is not None
        prompt.value, prompt.default_digest = "Custom topic guidance", "retired-default"

    events: asyncio.Queue[str] = asyncio.Queue()
    engine = committed_database.kw["bind"]
    async with engine.connect() as listener:
        connection = (await listener.get_raw_connection()).driver_connection

        def listen(_connection, _pid, _channel, name):
            events.put_nowait(name)

        await connection.add_listener(_CHANGE_CHANNEL, listen)
        try:
            async with _standalone(settings.POSTGRES_DB) as client:
                root = "/api/params"
                limit = f"{root}/{Params.HTTP_RATE_LIMIT_PER_MINUTE}"
                response = await client.put(limit, content=b"not a JSON document")
                assert response.status_code == 401 and response.headers["WWW-Authenticate"] == "Bearer"
                assert (await client.put(limit, headers=read_only, content=b"not a JSON document")).status_code == 403
                assert (await client.put(limit, headers=other_domain, json={"value": "3"})).json() == {
                    "detail": "Missing parameter domain privilege",
                }
                assert (await client.put(limit, headers=headers, json={"value": "0"})).status_code == 422
                assert (await client.put(f"{root}/{Params.AUTH_SECRET_KEY}", headers=headers, json={"value": secret})).status_code == 404
                goal = await client.put(f"{root}/{Params.GOAL_RUNTIME_SETTINGS}", headers=headers, json={"value": "{}"})
                assert (goal.status_code, goal.json()["detail"]) == (403, "Use the Goal settings API")
                unfinished = await client.put(
                    f"{root}/{Params.PLATFORM_SMTP_FROM}", headers=headers, json={"value": "synthetic@example.test"},
                )
                assert unfinished.status_code == 501
                assert events.empty()

                response = await client.put(limit, headers=headers, json={"value": "0003.000"})
                assert response.status_code == 200 and response.json()["value"] == "3"
                assert await asyncio.wait_for(events.get(), 2) == Params.HTTP_RATE_LIMIT_PER_MINUTE
                async with committed_database() as session:
                    assert await session.scalar(select(Param.value).where(Param.name == Params.HTTP_RATE_LIMIT_PER_MINUTE)) == "3"
                restored = await client.put(limit, headers=headers, json={"value": None})
                assert restored.status_code == 200 and restored.json()["value"] == "1000"
                assert await asyncio.wait_for(events.get(), 2) == Params.HTTP_RATE_LIMIT_PER_MINUTE

                flag = f"{root}/{Params.ALLOW_USER_REGISTRATION}"
                assert (await client.put(flag, headers=headers, json={"value": "ON"})).json()["value"] == "true"
                assert await asyncio.wait_for(events.get(), 2) == Params.ALLOW_USER_REGISTRATION
                assert (await client.get("/api/auth/registration-status")).json() == {
                    "registration_open": True, "initial_admin_required": False,
                }
                assert (await client.put(flag, headers=headers, json={"value": "off"})).json()["value"] == "false"
                assert await asyncio.wait_for(events.get(), 2) == Params.ALLOW_USER_REGISTRATION
                assert not (await client.get("/api/auth/registration-status")).json()["registration_open"]

                path = f"{root}/{secret_name}"
                for payload in ({"value": f"bad {secret}"}, {"value": [secret]}):
                    response = await client.put(path, headers=headers, json=payload)
                    assert response.status_code == 422 and secret not in response.text
                assert events.empty()
                response = await client.put(path, headers=headers, json={"value": f" {secret} "})
                assert response.status_code == 200 and response.json() == {
                    "status": "success", "name": secret_name, "value": None,
                    "secret": True, "configured": True, "prompt": None,
                }
                assert secret not in response.text
                assert await asyncio.wait_for(events.get(), 2) == secret_name
                listed = await client.get(root, headers=headers)
                assert secret not in listed.text
                expected = next(row for row in listed.json()["params"] if row["name"] == secret_name)
                assert expected == {k: v for k, v in response.json().items() if k != "status"}
                async with committed_database() as session:
                    raw = await session.scalar(select(Param.value).where(Param.name == secret_name))
                    assert raw is not None and secret not in raw and decrypt_value(raw) == secret
                response = await client.put(path, headers=headers, json={"value": None})
                assert response.json()["configured"] and not response.json()["value"] and events.empty()
                response = await client.put(path, headers=headers, json={"clear_secret": "true"})
                assert response.status_code == 200 and not response.json()["configured"]
                assert await asyncio.wait_for(events.get(), 2) == secret_name

                response = await client.put(f"{root}/{prompt_name}", headers=headers, json={"prompt_action": "keep_custom"})
                assert response.json()["value"] == "Custom topic guidance"
                assert response.json()["prompt"]["customized"] and not response.json()["prompt"]["default_changed"]
                assert await asyncio.wait_for(events.get(), 2) == prompt_name
                async with committed_database() as session:
                    stored = await session.get(Param, prompt_name)
                    assert stored is not None and stored.default_digest == prompt_default_digest(prompt_name)
                response = await client.put(f"{root}/{prompt_name}", headers=headers, json={"prompt_action": "use_default"})
                assert response.json()["value"] == response.json()["prompt"]["default_value"]
                assert not response.json()["configured"] and not response.json()["prompt"]["customized"]
                assert await asyncio.wait_for(events.get(), 2) == prompt_name
        finally:
            await connection.remove_listener(_CHANGE_CHANNEL, listen)


@pytest.mark.asyncio
async def test_native_params_revocation_while_a_write_waits_for_the_row(committed_database):
    headers, role, grants = await _writer(committed_database, "PARAMS_EDIT")
    name = Params.HTTP_RATE_LIMIT_PER_MINUTE
    async with _standalone(settings.POSTGRES_DB) as client:
        pending = None
        try:
            async with committed_database.begin() as holder:
                statement = select(Param.value).where(Param.name == name)
                original = await holder.scalar(statement.with_for_update())
                pending = asyncio.create_task(client.put(
                    f"/api/params/{name}", headers=headers, json={"value": "17"}, timeout=6,
                ))
                async with asyncio.timeout(3):
                    while True:
                        async with committed_database() as observer:
                            waiting = await observer.scalar(text(
                                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE "
                                "application_name = 'galaris-http-write' AND wait_event_type = 'Lock' "
                                "AND query LIKE '%public.params%FOR UPDATE%')"
                            ))
                        if waiting:
                            break
                        assert not pending.done(), "the request must wait for the parameter row"
                        await asyncio.sleep(0.01)
                async with committed_database.begin() as revoker:
                    result = await revoker.execute(delete(RolePrivilege).where(
                        RolePrivilege.role_id == role,
                        RolePrivilege.privilege_id == grants["PARAMS_EDIT"],
                    ))
                    assert result.rowcount == 1
            response = await pending
            assert response.status_code == 403
            async with committed_database() as checker:
                assert await checker.scalar(statement) == original
        finally:
            if pending is not None and not pending.done():
                pending.cancel()
                await asyncio.gather(pending, return_exceptions=True)
