"""The browser profile catalogue and shared fallback on standalone HTTP."""

import asyncio
from datetime import datetime, timezone
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import select, text, update
from sqlalchemy.ext.asyncio import AsyncSession

from app.llm import LLM, LLMProvider
from app.llm.profile_models import PROFILE_MODEL_FIELDS, LlmProfile
from core.authorize import Assignment
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.params import params_service
from core.params.consts import Params
from core.settings import settings
from core.user import UserModel, create_access_token
from main import app
from tests.authorization_fixtures import grant_privileges


_CATALOGUE = "/api/llm-profiles"
_FALLBACK = f"{_CATALOGUE}/default-fallback"
_FIELD = "default_fallback_profile_id"
_LOCK = text("SELECT pg_advisory_xact_lock(hashtext('app.llm.default-fallback-profile'))")


async def _auth(db: AsyncSession, *grants: str) -> tuple[dict[str, str], int]:
    user = UserModel(email=f"profiles-{uuid4()}@example.test", hashed_password="unused", is_active=True, language="fr")
    db.add(user)
    await db.flush()
    role = None
    if grants:
        await grant_privileges(db, user.id, *grants)
        role = (await db.scalars(select(Assignment.role_id).where(Assignment.user_id == user.id))).one()
    await db.commit()
    token = create_access_token({
        "sub": user.email, "user_id": user.id, "auth_version": user.auth_version, "role_id": role,
    })
    return {"Authorization": f"Bearer {token}"}, user.id


@pytest.mark.asyncio
async def test_profile_catalogue_and_shared_fallback_match_the_browser_contract(
    inference_db, committed_database, monkeypatch, unused_tcp_port,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    db = inference_db
    provider = LLMProvider(
        name="Synthetic disconnected provider", provider_type="openai_compatible",
        base_url=f"http://127.0.0.1:{unused_tcp_port}/v1", is_active=False,
    )
    models = {
        field: LLM(provider=provider, code=f"synthetic-{field}", label=f"Synthetic {field}",
                   llm_name=field, primary_capability="chat", service_capabilities=["chat"])
        for field in PROFILE_MODEL_FIELDS
    }
    db.add_all(models.values())
    await db.flush()
    choices = {field: model.id for field, model in models.items()}
    first = LlmProfile(
        code="temperature-primary", label="Synthèse principale",
        created_at=datetime(2026, 8, 24, 18, 12, 3, 10, tzinfo=timezone.utc),
        updated_at=datetime(2026, 8, 24, 18, 12, 3, tzinfo=timezone.utc),
        text_ultra_low_reasoning_effort="none", text_low_reasoning_effort="low",
        text_standard_reasoning_effort="xhigh", text_high_reasoning_effort="max",
        decision_fallback_policy="disabled", **choices,
    )
    second = LlmProfile(code="temperature-fallback", label="Synthèse de repli")
    db.add_all([first, second])
    await db.commit()
    assert await params_service.set(Params.LLM_PROFILE_ID, str(first.id))
    reader, _ = await _auth(db, "LLM_PROFILE_ACCESS")
    editor, _ = await _auth(db, "LLM_PROFILE_EDIT")
    no_grants, _ = await _auth(db)
    counters = text("SELECT (SELECT count(*) FROM public.llm_calls), "
                    "(SELECT count(*) FROM public.llm_inferences), "
                    "(SELECT count(*) FROM public.llm_provider_permits)")
    count_before = (await db.execute(counters)).one()
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        detail = f"{_CATALOGUE}/{first.id}"
        old_put = await legacy.put(_FALLBACK, headers=editor, json={_FIELD: second.id})
        old_list = await legacy.get(_CATALOGUE, headers=reader)
        old_detail = await legacy.get(detail, headers=editor)
        assert [old_list.status_code, old_detail.status_code, old_put.status_code] == [200, 200, 200]
        assert old_detail.json()["id"] == first.id
        assert old_list.json()[_FIELD] == second.id
        assert old_list.json()["current_profile_id"] == first.id
        new_list = await native.get(_CATALOGUE, headers=reader)
        new_detail = await native.get(detail, headers=editor)
        assert [new_list.status_code, new_detail.status_code] == [200, 200]
        assert new_list.json() == old_list.json()
        assert new_detail.json() == old_detail.json()
        assert new_detail.json().items() >= choices.items()
        assert new_detail.json()["decision_fallback_policy"] == "disabled"
        assert new_detail.json()["created_at"] == "2026-08-24T18:12:03.000010Z"
        assert new_detail.json()["updated_at"] == "2026-08-24T18:12:03Z"
        assert "is_default_fallback" not in new_detail.json()
        assert [row["id"] for row in new_list.json()["profiles"]] == sorted(
            row["id"] for row in new_list.json()["profiles"]
        )
        assert (await native.get(_CATALOGUE, headers=editor)).json() == new_list.json()
        assert (await native.get(detail, headers=reader)).json() == new_detail.json()

        assert (await native.put(_FALLBACK, headers=reader, json={_FIELD: first.id})).status_code == 403
        assert (await native.get(_CATALOGUE, headers=no_grants)).status_code == 403
        assert (await native.get(detail, headers=no_grants)).status_code == 403
        unsigned = await native.get(_CATALOGUE)
        assert unsigned.status_code == 401 and unsigned.headers["www-authenticate"] == "Bearer"

        for bad_id, expected in [("not-an-id", 422), ("default-fallback", 422), ("-42", 404)]:
            path = f"{_CATALOGUE}/{bad_id}"
            oracle = await legacy.get(path, headers=reader)
            actual = await native.get(path, headers=reader)
            assert actual.status_code == oracle.status_code == expected
            assert actual.json() == oracle.json()
            if expected == 404:
                assert actual.json() == {"detail": "Profil -42 introuvable"}
        for body, expected in [({}, 422), ({_FIELD: 0}, 422), ({_FIELD: 1.5}, 422),
                               ({_FIELD: 2**31}, 422), ({_FIELD: 12345678}, 404)]:
            oracle = await legacy.put(_FALLBACK, headers=editor, json=body)
            actual = await native.put(_FALLBACK, headers=editor, json=body)
            assert actual.status_code == oracle.status_code == expected
            assert actual.json() == oracle.json()
        assert (await native.get(_CATALOGUE, headers=reader)).json() == new_list.json()

        no_op = await native.put(_FALLBACK, headers=editor, json={_FIELD: str(second.id)})
        assert no_op.status_code == 200 and no_op.json() == old_put.json()
        assert (await native.get(_CATALOGUE, headers=editor)).json() == new_list.json()

        switched = await native.put(_FALLBACK, headers=editor, json={_FIELD: first.id})
        assert switched.status_code == 200 and switched.json() == {_FIELD: first.id}
        changed = (await legacy.get(_CATALOGUE, headers=reader)).json()
        assert (await native.get(_CATALOGUE, headers=reader)).json() == changed
        assert changed[_FIELD] == changed["current_profile_id"] == first.id
        previous = {row["id"]: row for row in new_list.json()["profiles"]}
        for row in changed["profiles"]:
            prior = previous[row["id"]]
            later = datetime.fromisoformat(row["updated_at"]) > datetime.fromisoformat(prior["updated_at"])
            assert later == (row["id"] in {first.id, second.id})
            assert {k: v for k, v in row.items() if k != "updated_at"} == {
                k: v for k, v in prior.items() if k != "updated_at"
            }

        cleared = await native.put(_FALLBACK, headers=editor, json={_FIELD: None})
        assert cleared.status_code == 200 and cleared.json() == {_FIELD: None}
        same = (await legacy.get(_CATALOGUE, headers=reader)).json()
        assert same == (await native.get(_CATALOGUE, headers=reader)).json()
        assert same[_FIELD] is None and same["current_profile_id"] == first.id
        assert (await db.execute(counters)).one() == count_before


@pytest.mark.asyncio
@pytest.mark.parametrize(("revoked", "denial"), [("credential", 401), ("grant", 403)])
async def test_profile_fallback_rechecks_the_exact_write_grant_after_waiting(
    inference_db, committed_database, revoked, denial,
):
    profile = LlmProfile(code="synthetic-waiting-profile", label="Synthetic waiting profile")
    db = inference_db
    db.add(profile)
    await db.commit()
    editor, editor_id = await _auth(db, "LLM_PROFILE_EDIT")
    observer, _ = await _auth(db, "LLM_PROFILE_ACCESS")
    original = await db.scalar(select(LlmProfile.id).where(LlmProfile.is_default_fallback))

    async def wait_on_legacy_lock() -> None:
        async with asyncio.timeout(3):
            while True:
                async with committed_database() as conn:
                    waiting = await conn.scalar(text("""
                        SELECT EXISTS (
                            SELECT 1 FROM pg_stat_activity WHERE datname=current_database()
                            AND application_name='galaris-http-write' AND wait_event_type='Lock'
                            AND wait_event='advisory' AND query LIKE '%app.llm.default-fallback-profile%'
                        )
                    """))
                if waiting:
                    return
                await asyncio.sleep(.025)

    async with _standalone(settings.POSTGRES_DB) as native:
        pending = None
        try:
            async with committed_database.begin() as writer:
                await writer.execute(_LOCK)
                pending = asyncio.create_task(native.put(_FALLBACK, headers=editor, json={_FIELD: profile.id}))
                await wait_on_legacy_lock()
                assert not pending.done()
                assert (await native.get(_CATALOGUE, headers=observer)).json()[_FIELD] == original
                async with committed_database.begin() as revoke:
                    if revoked == "credential":
                        await revoke.execute(
                            update(UserModel).where(UserModel.id == editor_id).values(auth_version=UserModel.auth_version + 1)
                        )
                    else:
                        await revoke.execute(
                            text("""DELETE FROM public.role_privileges
                                    WHERE role_id = (SELECT role_id FROM public.assignments WHERE user_id = :actor)"""),
                            {"actor": editor_id},
                        )
            assert (await pending).status_code == denial
            assert (await native.get(_CATALOGUE, headers=observer)).json()[_FIELD] == original
            assert (await db.scalar(select(LlmProfile.is_default_fallback).where(LlmProfile.id == profile.id))) is False
        finally:
            if pending is not None and not pending.done():
                pending.cancel()
                await asyncio.gather(pending, return_exceptions=True)
