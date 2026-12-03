"""The profile panel opens and saves personal model settings on standalone HTTP."""

import asyncio
from datetime import datetime, timezone

import httpx
import pytest
from sqlalchemy import select, text, update

from app.llm import LLM, LLMProvider
from app.llm.profile_models import LlmProfile, UserLlmPreferences
from app.llm.tests.test_native_profile_administration import _auth
from app.llm.tests.test_native_responses_gateway_tools import _issue
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.params import params_service
from core.params.consts import Params
from core.settings import settings
from core.user import UserModel
from main import app


_PREFERENCES = "/api/llm/me/preferences"
_OPTIONS = "/api/llm/me/options?include_native_voices=false"
_DEFAULT = {"profile_id": None, "voice_llm_id": None, "voice_mode": "tts", "voice_code": None}


@pytest.mark.asyncio
async def test_personal_model_panel_loads_and_persists_current_or_selected_profile(
    inference_db, committed_database, monkeypatch,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    db = inference_db
    active = LlmProfile(code="sample-active-profile", label="Profil principal de test")
    saved = LlmProfile(code="sample-personal-profile", label="Profil personnel de test")
    db.add_all([active, saved])
    await db.commit()
    assert await params_service.set(Params.LLM_PROFILE_ID, str(active.id))
    owner, _ = await _auth(db)
    peer, _ = await _auth(db)
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        reference = await legacy.get(_PREFERENCES, headers=owner)
        reference_options = await legacy.get(_OPTIONS, headers=owner)
        reference_save = await legacy.put(_PREFERENCES, headers=owner, json={"profile_id": saved.id})
        assert [reference.status_code, reference_options.status_code, reference_save.status_code] == [200, 200, 200]
        assert reference.json() == _DEFAULT
        assert reference_options.json()["current_profile_id"] == active.id
        assert reference_save.json() == {**_DEFAULT, "profile_id": saved.id}

        reopened = await native.get(_PREFERENCES, headers=owner)
        options = await native.get(_OPTIONS, headers=owner)
        reset = await native.put(_PREFERENCES, headers=owner, json=_DEFAULT)
        assert [reopened.status_code, options.status_code, reset.status_code] == [200, 200, 200]
        assert reopened.json() == reference_save.json()
        assert reset.json() == reference.json()
        assert options.json() == reference_options.json()
        assert (await legacy.get(_PREFERENCES, headers=owner)).json() == _DEFAULT
        assert (await native.get(_PREFERENCES, headers=peer)).json() == _DEFAULT


@pytest.mark.asyncio
async def test_personal_voices_use_live_metadata_only_and_reject_api_credentials_and_invalid_selections(
    inference_db, committed_database, monkeypatch, unused_tcp_port,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    db = inference_db
    active = LLMProvider(name="Synthetic local speech", provider_type="openai_compatible",
                         base_url=f"http://127.0.0.1:{unused_tcp_port}/v1", is_active=True)
    dormant = LLMProvider(name="Synthetic dormant speech", provider_type="openai_compatible",
                          base_url=f"http://127.0.0.1:{unused_tcp_port}/v1", is_active=False)
    hidden = LLMProvider(name="Synthetic removed speech", provider_type="openai_compatible",
                         base_url=f"http://127.0.0.1:{unused_tcp_port}/v1", is_active=True,
                         deleted_at=datetime.now(timezone.utc))

    def model(provider: LLMProvider, name: str, *caps: str) -> LLM:
        return LLM(provider=provider, code=f"synthetic-pref-{name}", label=f"Preference {name}", llm_name=name,
                   primary_capability="speech", service_capabilities=list(caps))

    tts = model(active, "speak", "speech")
    realtime = model(active, "live", "realtime_conversation")
    dormant_model = model(dormant, "dormant", "speech")
    hidden_model = model(hidden, "hidden", "speech")
    hidden_model.deleted_at = hidden.deleted_at
    deleted = model(active, "deleted", "speech")
    deleted.deleted_at = datetime.now(timezone.utc)
    primary_only = model(active, "primary", "chat")
    db.add_all([tts, realtime, dormant_model, hidden_model, deleted, primary_only])
    await db.commit()
    owner, owner_id = await _auth(db)
    peer, _ = await _auth(db)

    count_queries = text("""
        SELECT (SELECT count(*) FROM public.llm_calls), (SELECT count(*) FROM public.llm_inferences),
               (SELECT count(*) FROM public.llm_provider_permits)
    """)
    initial = (await db.execute(count_queries)).one()
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        for endpoint in (_PREFERENCES, _OPTIONS):
            unsigned = await native.get(endpoint)
            assert unsigned.status_code == 401 and unsigned.headers["www-authenticate"] == "Bearer"
        personal_token = await _issue(legacy, owner["Authorization"].removeprefix("Bearer "), "Preferences scope")
        for method, endpoint, data in [("GET", _PREFERENCES, None), ("GET", _OPTIONS, None),
                                       ("PUT", _PREFERENCES, {"voice_llm_id": tts.id})]:
            expected = await legacy.request(method, endpoint, headers=personal_token, json=data)
            actual = await native.request(method, endpoint, headers=personal_token, json=data)
            assert actual.status_code == expected.status_code == 403
            assert actual.json() == expected.json()

        reference = await legacy.get(_OPTIONS, headers=owner)
        choices = await native.get(_OPTIONS, headers=owner)
        assert choices.status_code == reference.status_code == 200 and choices.json() == reference.json()
        assert {"id": tts.id, "label": "Synthetic local speech — Preference speak"} in choices.json()["voices"]
        advertised = {choice["id"] for choice in choices.json()["voices"]}
        assert advertised.isdisjoint([realtime.id,dormant_model.id,hidden_model.id,deleted.id,primary_only.id])
        assert choices.json()["native_voices"] == [] and choices.json()["native_voices_error"] is False
        not_local = await native.get("/api/llm/me/options?include_native_voices=true", headers=owner)
        assert not_local.status_code == 501
        invalid_bool = "/api/llm/me/options?include_native_voices=unknown"
        actual = await native.get(invalid_bool, headers=owner)
        expected = await legacy.get(invalid_bool, headers=owner)
        assert actual.status_code == expected.status_code == 422 and actual.json() == expected.json()

        valid = await native.put(_PREFERENCES, headers=owner, json={"voice_llm_id": tts.id})
        assert valid.status_code == 200 and valid.json() == {**_DEFAULT, "voice_llm_id": tts.id}
        for body, want in [
            ({"user_id": owner_id}, 422),
            ({"profile_id": 0}, 422),
            ({"voice_mode": None}, 422),
            ({"voice_code": "native-only"}, 422),
            ({"voice_llm_id": realtime.id, "voice_mode": "realtime", "voice_code": " "}, 422),
            ({"profile_id": 13456789}, 400),
            ({"voice_llm_id": realtime.id}, 400),
            ({"voice_llm_id": dormant_model.id}, 400),
            ({"voice_llm_id": hidden_model.id}, 400),
            ({"voice_llm_id": deleted.id}, 400),
            ({"voice_llm_id": primary_only.id}, 400),
            ({"user_id": owner_id, "voice_llm_id": tts.id}, 422),
        ]:
            expected = await legacy.put(_PREFERENCES, headers=owner, json=body)
            denied = await native.put(_PREFERENCES, headers=owner, json=body)
            assert denied.status_code == expected.status_code == want, (body, denied.text, expected.text)
            assert denied.json() == expected.json()
        assert (await native.get(_PREFERENCES, headers=owner)).json() == valid.json()

        selected = await native.put(_PREFERENCES, headers=owner, json={
            "voice_llm_id": realtime.id, "voice_mode": "realtime", "voice_code": "  voice:local-only  ",
        })
        assert selected.status_code == 200
        assert selected.json() == {**_DEFAULT, "voice_llm_id": realtime.id, "voice_mode": "realtime",
                                   "voice_code": "voice:local-only"}
        persisted = await db.scalar(select(UserLlmPreferences).where(UserLlmPreferences.user_id == owner_id))
        assert persisted is not None and persisted.voice_code == "voice:local-only"
        assert (await legacy.get(_PREFERENCES, headers=owner)).json() == selected.json()
        assert (await native.get(_PREFERENCES, headers=peer)).json() == _DEFAULT
        assert (await native.put(_PREFERENCES, headers=owner, json={})).json() == _DEFAULT
        assert (await legacy.get(_PREFERENCES, headers=owner)).json() == _DEFAULT
        assert (await db.execute(count_queries)).one() == initial


@pytest.mark.asyncio
async def test_personal_preferences_do_not_save_under_a_revoked_browser_credential(
    inference_db, committed_database,
):
    db = inference_db
    profile = LlmProfile(code="sample-revoked-user", label="Profil testé après révocation")
    db.add(profile)
    await db.commit()
    owner, owner_id = await _auth(db)
    async with _standalone(settings.POSTGRES_DB) as native:
        pending = None
        try:
            async with committed_database.begin() as revoker:
                await revoker.execute(
                    update(UserModel).where(UserModel.id == owner_id).values(auth_version=UserModel.auth_version + 1)
                )
                pending = asyncio.create_task(native.put(_PREFERENCES, headers=owner, json={"profile_id": profile.id}))
                async with asyncio.timeout(3):
                    while True:
                        async with committed_database() as observer:
                            waiting = await observer.scalar(text("""
                                SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database()
                                    AND application_name='galaris-http-write' AND wait_event_type='Lock'
                                    AND query LIKE '%auth_version=$2%FOR SHARE%')
                            """))
                        if waiting:
                            break
                        await asyncio.sleep(.025)
                assert not pending.done()
            assert (await pending).status_code == 401
            assert await db.scalar(select(UserLlmPreferences.id).where(UserLlmPreferences.user_id == owner_id)) is None
        finally:
            if pending is not None and not pending.done():
                pending.cancel()
                await asyncio.gather(pending, return_exceptions=True)
