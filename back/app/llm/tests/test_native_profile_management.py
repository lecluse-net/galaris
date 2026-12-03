"""The LLM page can administer and apply real shared profiles on standalone HTTP."""

import asyncio

import httpx
import pytest
from sqlalchemy import delete, select, text

from app.llm import LLM, LLMProvider
from app.llm.profile_models import LlmProfile, UserLlmPreferences
from app.llm.tests.test_native_profile_administration import _CATALOGUE, _FALLBACK, _FIELD, _auth
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.params import params_service
from core.params.consts import Params
from core.params.models import Param
from core.settings import settings
from main import app


@pytest.mark.asyncio
async def test_profile_management_creates_edits_applies_and_deletes_through_http(
    inference_db, committed_database, monkeypatch,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    db = inference_db
    legacy_profile = LlmProfile(code="preview-legacy", label="Preview legacy")
    native_profile = LlmProfile(code="preview-native", label="Preview native")
    db.add_all([legacy_profile, native_profile])
    await db.commit()
    editor, _ = await _auth(db, "LLM_PROFILE_EDIT")
    reader, _ = await _auth(db, "LLM_PROFILE_ACCESS")

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        legacy_path = f"{_CATALOGUE}/{legacy_profile.id}"
        old_created = await legacy.post(_CATALOGUE, headers=editor, json={"label": "Œil – château"})
        old_edited = await legacy.put(legacy_path, headers=editor, json={"label": " Legacy renommé "})
        old_applied = await legacy.post(f"{legacy_path}/use", headers=editor)
        old_deleted = await legacy.delete(legacy_path, headers=editor)
        assert [old_created.status_code, old_edited.status_code, old_applied.status_code, old_deleted.status_code] == [
            201, 200, 200, 204,
        ]
        assert old_created.json()["code"] == "oeil-chateau"
        assert old_edited.json()["label"] == "Legacy renommé"

        native_path = f"{_CATALOGUE}/{native_profile.id}"
        created = await native.post(_CATALOGUE, headers=editor, json={"label": "Oeil château"})
        edited = await native.put(native_path, headers=editor, json={"label": " Native renommé "})
        applied = await native.post(f"{native_path}/use", headers=editor)
        deleted = await native.delete(native_path, headers=editor)
        assert [created.status_code, edited.status_code, applied.status_code, deleted.status_code] == [201, 200, 200, 204]
        assert created.json()["code"] == "oeil-chateau-2"
        assert edited.json()["label"] == "Native renommé" and edited.json()["code"] == "preview-native"
        assert applied.json() == {"profile_id": native_profile.id, "current_profile_id": native_profile.id}
        assert deleted.content == b""
        assert (await native.get(native_path, headers=reader)).status_code == 404
        catalogue = (await native.get(_CATALOGUE, headers=reader)).json()
        survivor = min(row["id"] for row in catalogue["profiles"])
        assert catalogue["current_profile_id"] == survivor
        assert await db.scalar(select(Param.value).where(Param.name == Params.LLM_PROFILE_ID)) == str(survivor)


@pytest.mark.asyncio
async def test_profile_patch_and_apply_preserve_presence_validation_and_the_embedding_intent(
    inference_db, committed_database, monkeypatch, unused_tcp_port,
):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    db = inference_db
    upstream = LLMProvider(name="Local inactive profile fixture", provider_type="openai_compatible",
                           base_url=f"http://127.0.0.1:{unused_tcp_port}/v1", is_active=False)
    chat = LLM(provider=upstream, code="synthetic-patch-chat", label="Chat patch fixture", llm_name="chat",
               primary_capability="vision", service_capabilities=["chat"])
    vector = LLM(provider=upstream, code="synthetic-patch-vector", label="Vector patch fixture", llm_name="vector",
                 primary_capability="embedding", service_capabilities=["embedding"])
    replacement_vector = LLM(provider=upstream, code="synthetic-patch-other-vector", label="Second vector",
                             llm_name="second-vector", primary_capability="embedding", service_capabilities=["embedding"])
    db.add_all([chat, vector, replacement_vector])
    await db.flush()
    replacement = await db.scalar(select(LlmProfile).order_by(LlmProfile.id).limit(1))
    assert replacement is not None
    replacement.vector_llm_id = replacement_vector.id
    profile = LlmProfile(code="preview-live", label="Original synthetic profile", text_low_llm_id=chat.id)
    db.add(profile)
    await db.commit()
    assert await params_service.set(Params.LLM_PROFILE_ID, str(replacement.id))
    editor, editor_id = await _auth(db, "LLM_PROFILE_EDIT")
    reader, _ = await _auth(db, "LLM_PROFILE_ACCESS")
    db.add(UserLlmPreferences(user_id=editor_id, profile_id=profile.id))
    await db.commit()
    route = f"{_CATALOGUE}/{profile.id}"
    apply = f"{route}/use"
    counts = text("""
        SELECT (SELECT count(*) FROM public.memory_automation_jobs
                 WHERE kind='semantic_reconcile' AND payload='{}'::jsonb AND status='pending'),
               (SELECT count(*) FROM public.llm_calls),
               (SELECT count(*) FROM public.llm_inferences),
               (SELECT count(*) FROM public.llm_provider_permits)
    """)

    async def ledger():
        async with committed_database() as observer:
            return (await observer.execute(counts)).one()

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        start = await ledger()
        for method, url, data in [("POST", _CATALOGUE, {"label": "Not authorized"}),
                                  ("PUT", route, {"label": "Not authorized"}),
                                  ("POST", apply, None), ("DELETE", route, None)]:
            response = await native.request(method, url, headers=reader, json=data)
            assert response.status_code == 403
        assert await ledger() == start

        for body, expected in [
            ({"label": ""}, 422),
            ({"decision_fallback_policy": None}, 422),
            ({"text_standard_reasoning_effort": "unsupported"}, 422),
            ({"text_standard_llm_id": 1.5}, 422),
            ({"text_standard_llm_id": 2**31}, 400),
            ({"text_standard_llm_id": vector.id}, 400),
            ({"decision_llm_id": chat.id, "text_standard_llm_id": vector.id}, 400),
            ({"label": replacement.label}, 400),
        ]:
            expected_response = await legacy.put(route, headers=editor, json=body)
            actual = await native.put(route, headers=editor, json=body)
            assert actual.status_code == expected_response.status_code == expected
            assert actual.json() == expected_response.json()

        changed = await native.put(route, headers=editor, json={
            "label": None, "code": "ignored", "text_standard_llm_id": str(chat.id),
            "text_standard_reasoning_effort": "minimal", "vector_llm_id": vector.id,
            "decision_fallback_policy": "disabled", "image_llm_id": vector.id,
        })
        assert changed.status_code == 200
        projection = changed.json()
        assert projection["label"] == "Original synthetic profile" and projection["code"] == "preview-live"
        assert projection["text_low_llm_id"] == projection["text_standard_llm_id"] == chat.id
        assert projection["text_standard_reasoning_effort"] == "low"
        assert projection["vector_llm_id"] == projection["image_llm_id"] == vector.id
        assert projection["decision_fallback_policy"] == "disabled"
        assert (await legacy.get(route, headers=reader)).json() == projection
        assert await ledger() == start

        cleared = await native.put(route, headers=editor, json={"text_low_llm_id": None})
        assert cleared.status_code == 200
        assert cleared.json()["text_low_llm_id"] is None
        assert cleared.json()["text_standard_reasoning_effort"] == "low"
        repeated = await native.put(route, headers=editor, json={"text_low_llm_id": None, "label": None})
        assert repeated.json() == cleared.json()
        assert (await native.put(_FALLBACK, headers=editor, json={_FIELD: profile.id})).status_code == 200

        old_use = await legacy.post(f"{_CATALOGUE}/{replacement.id}/use", headers=editor)
        assert old_use.status_code == 200
        assert await ledger() == (start[0] + 1, *start[1:])

        async with committed_database.begin() as inject:
            await inject.execute(text("""
                CREATE FUNCTION reject_synthetic_profile_receipt() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN
                    IF NEW.kind='semantic_reconcile' THEN RAISE EXCEPTION 'synthetic profile receipt failure'; END IF;
                    RETURN NEW;
                END; $$
            """))
            await inject.execute(text("""
                CREATE TRIGGER reject_synthetic_profile_receipt BEFORE INSERT ON public.memory_automation_jobs
                FOR EACH ROW EXECUTE FUNCTION reject_synthetic_profile_receipt()
            """))
        failed_use = await native.post(apply, headers=editor)
        assert failed_use.status_code == 500
        assert (await native.get(_CATALOGUE, headers=reader)).json()["current_profile_id"] == replacement.id
        assert "synthetic profile receipt" not in failed_use.text
        assert await ledger() == (start[0] + 1, *start[1:])
        async with committed_database.begin() as inject:
            await inject.execute(text("ALTER TABLE public.memory_automation_jobs DISABLE TRIGGER reject_synthetic_profile_receipt"))

        used = await native.post(apply, headers=editor)
        assert used.status_code == 200
        assert used.json() == {"profile_id": profile.id, "current_profile_id": profile.id}
        assert (await native.get(_CATALOGUE, headers=reader)).json()[_FIELD] == profile.id
        assert await ledger() == (start[0] + 2, *start[1:])

        async with committed_database.begin() as inject:
            await inject.execute(text("ALTER TABLE public.memory_automation_jobs ENABLE TRIGGER reject_synthetic_profile_receipt"))
        assert (await native.put(route, headers=editor, json={
            "label": "Should roll back", "vector_llm_id": replacement_vector.id,
        })).status_code == 500
        assert (await native.delete(route, headers=editor)).status_code == 500
        live = (await native.get(route, headers=reader)).json()
        assert live["vector_llm_id"] == vector.id and live["label"] == "Original synthetic profile"
        assert await db.scalar(select(UserLlmPreferences.profile_id).where(UserLlmPreferences.user_id == editor_id)) == profile.id
        current = (await native.get(_CATALOGUE, headers=reader)).json()
        assert current[_FIELD] == current["current_profile_id"] == profile.id
        assert await ledger() == (start[0] + 2, *start[1:])
        async with committed_database.begin() as inject:
            await inject.execute(text("DROP TRIGGER reject_synthetic_profile_receipt ON public.memory_automation_jobs"))
            await inject.execute(text("DROP FUNCTION reject_synthetic_profile_receipt()"))

        assert (await native.put(route, headers=editor, json={"vector_llm_id": replacement_vector.id})).status_code == 200
        assert await ledger() == (start[0] + 3, *start[1:])
        assert (await native.delete(route, headers=editor)).status_code == 204
        assert await db.scalar(select(UserLlmPreferences.profile_id).where(UserLlmPreferences.user_id == editor_id)) is None
        current = (await native.get(_CATALOGUE, headers=reader)).json()
        assert current[_FIELD] is None and current["current_profile_id"] == replacement.id
        assert await ledger() == (start[0] + 4, *start[1:])


@pytest.mark.asyncio
async def test_two_browser_deletes_cannot_remove_the_final_profile(inference_db, committed_database, monkeypatch):
    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    db = inference_db
    first = LlmProfile(code="synthetic-race-first", label="Synthetic race first")
    second = LlmProfile(code="synthetic-race-second", label="Synthetic race second")
    db.add_all([first, second])
    await db.flush()
    await db.execute(delete(LlmProfile).where(LlmProfile.id.not_in([first.id, second.id])))
    await db.commit()
    assert await params_service.set(Params.LLM_PROFILE_ID, str(first.id))
    editor, _ = await _auth(db, "LLM_PROFILE_EDIT")
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        outcomes = await asyncio.gather(*(
            native.delete(f"{_CATALOGUE}/{profile.id}", headers=editor) for profile in (first, second)
        ))
        assert sorted(response.status_code for response in outcomes) == [204, 409]
        [survivor] = (await db.scalars(select(LlmProfile.id))).all()
        listing = (await native.get(_CATALOGUE, headers=editor)).json()
        assert listing["current_profile_id"] == survivor
        assert await db.scalar(select(Param.value).where(Param.name == Params.LLM_PROFILE_ID)) == str(survivor)
        oracle = await legacy.delete(f"{_CATALOGUE}/{survivor}", headers=editor)
        conflict = next(response for response in outcomes if response.status_code == 409)
        assert conflict.status_code == oracle.status_code == 409 and conflict.json() == oracle.json()
