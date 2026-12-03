"""Persist the standard OpenRouter provider editor form without a provider call."""

import asyncio
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import select, text

from app.llm.provider_models import LLMProvider
from core.socket.tests.test_socket_standalone import mounted_socket
from core.user.models import User
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.authorization_fixtures import grant_privileges


CATALOG = "/api/llm-providers/catalog"
WRITE = f"{CATALOG}/openrouter"
OFFICIAL = "https://openrouter.ai/api/v1"
KEY = "synthetic-openrouter-editor-key-28"
ROTATED = "synthetic-openrouter-editor-key-29"
MANAGEMENT = "synthetic-openrouter-management-key-39"
MISPLACED = "synthetic-private-old-credential-in-an-unsafe-field"
PASSWORD = "Synthetic OpenRouter editor test password 67"


@pytest.mark.asyncio
async def test_native_builtin_openrouter_editor_configures_the_bootstrap_row_without_disclosing_keys(committed_database):
    async with committed_database.begin() as writer:
        users = []
        for privilege in ("LLM_PROVIDER_EDIT", "LLM_PROVIDER_ACCESS", "LLM_MODEL_EDIT"):
            user = User(email=f"provider-{uuid4().hex}@example.com", display_name="Synthetic Provider account",
                        hashed_password=encrypt_password(PASSWORD), is_active=True)
            writer.add(user)
            await writer.flush()
            await grant_privileges(writer, user.id, privilege)
            users.append((user.id, user.email))
        provider = await writer.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openrouter"))
        if provider is None:
            provider = LLMProvider(name="OpenRouter", catalog_code="openrouter", base_url=OFFICIAL)
            writer.add(provider)
        provider.api_key = None
        provider.management_api_key = None
        provider.configuration = {}
        # A historical URL may have carried a secret in the wrong field.
        # Neither the detail projection nor the new write may disclose it.
        provider.transcription_base_url = f"https://speech.example.test/v1?api_key={MISPLACED}"
        foreign = LLMProvider(name="Unrelated synthetic provider", base_url="https://other.example.test/v1")
        writer.add(foreign)
        await writer.flush()
        identity, other = provider.id, foreign.id

    async def stored():
        async with committed_database() as db:
            row = await db.get(LLMProvider, identity)
            assert row is not None
            return (row.api_key, row.management_api_key, row.is_active, row.max_concurrent_calls,
                    row.base_url, row.transcription_base_url, row.updated_by)

    async with (
        mounted_socket() as (process, endpoint),
        httpx.AsyncClient(base_url=endpoint, timeout=7, trust_env=False) as api,
    ):
        detail = f"/api/llm-providers/{identity}"
        headers = []
        for _, email in users:
            api.cookies.clear()
            login = await api.post("/api/auth/login-json", json={"email":email, "password":PASSWORD})
            assert login.status_code == 200, login.text
            headers.append({"Authorization":f"Bearer {login.json()['access_token']}"})
        api.cookies.clear()
        editor, reader, model_editor = headers

        before = await api.get(detail, headers=reader)
        assert before.status_code == 200, before.text
        assert before.json()["api_key"] is None and not before.json()["api_key_configured"]
        assert before.json()["management_api_key_configured"] is False
        assert before.json()["transcription_base_url"] == "https://speech.example.test/v1"
        assert MISPLACED not in before.text
        assert (await api.get(detail, headers=model_editor)).status_code == 403
        assert (await api.get(f"/api/llm-providers/{other}", headers=editor)).status_code == 404

        # Exact shape sent by ProviderWorkspace.vue for a fixed built-in.
        form = {"api_key":KEY, "management_api_key":f"  {MANAGEMENT}  ", "is_active":True,
                "max_concurrent_calls":0, "configuration":{}, "user_id":None,
                "subscription_acknowledged":False}
        assert (await api.put(WRITE, json=form)).status_code == 401
        assert (await api.put(WRITE, headers=reader, json=form)).status_code == 403
        assert (await api.put(WRITE, headers=model_editor, json=form)).status_code == 403
        assert (await stored())[:2] == (None, None)
        for malformed in ({"max_concurrent_calls":None}, {"max_concurrent_calls":-1},
                          {"user_id":users[0][0]}, {"base_url":"https://unexpected.example.test"},
                          {"configuration":{"Authorization":KEY}}):
            rejected = await api.put(WRITE, headers=editor, json={**form, **malformed})
            assert rejected.status_code == 422 and KEY not in rejected.text and MANAGEMENT not in rejected.text
        assert (await stored())[:2] == (None, None)

        saved = await api.put(WRITE, headers=editor, json=form)
        assert saved.status_code == 200, saved.text
        value = saved.json()
        assert value["id"] == identity and value["catalog_code"] == "openrouter" and value["is_custom"] is False
        assert value["is_active"] and value["api_key_configured"] and value["management_api_key_configured"]
        assert value["provider_type"] == "openai_compatible" and value["base_url"] == OFFICIAL
        assert value["transcription_base_url"] is None and value["max_concurrent_calls"] == 0
        assert "api_key" not in value and "management_api_key" not in value
        assert KEY not in saved.text and MANAGEMENT not in saved.text

        expected = await stored()
        encrypted, management = expected[:2]
        assert encrypted and management and encrypted != KEY and management != MANAGEMENT
        assert get_encryption_service().decrypt(encrypted) == KEY
        assert get_encryption_service().decrypt(management) == MANAGEMENT
        assert expected[2:] == (True, 0, OFFICIAL, None, users[0][0])
        reread = await api.get(detail, headers=reader)
        assert reread.status_code == 200 and reread.json() == {**value, "api_key":None}
        catalog = await api.get(CATALOG, headers=reader)
        assert catalog.status_code == 200, catalog.text
        [card] = [item for item in catalog.json()["items"] if item["code"] == "openrouter"]
        assert card["connection"] == value
        assert all(secret not in reread.text and secret not in catalog.text
                   for secret in (KEY, MANAGEMENT, encrypted, management, MISPLACED))

        disabled = await api.put(WRITE, headers=editor, json={"is_active":False})
        assert disabled.status_code == 200 and not disabled.json()["is_active"]
        assert (await stored())[:4] == (encrypted, management, False, 0)
        reactivated = await api.put(WRITE, headers=editor, json={"api_key":ROTATED, "is_active":True})
        assert reactivated.status_code == 200 and reactivated.json()["is_active"]
        next_key, same_management, *_ = await stored()
        assert next_key and get_encryption_service().decrypt(next_key) == ROTATED
        assert next_key != encrypted and same_management == management and ROTATED not in reactivated.text

        cleared = await api.put(WRITE, headers=editor, json={"api_key":None, "management_api_key":"  "})
        assert cleared.status_code == 200
        assert not cleared.json()["api_key_configured"] and not cleared.json()["management_api_key_configured"]
        assert (await stored())[:4] == (None, None, True, 0)
        retained_cipher = await api.put(WRITE, headers=editor, json={"api_key":next_key})
        assert retained_cipher.status_code == 200 and next_key not in retained_cipher.text
        assert (await stored())[0] == next_key

        # The JWT predates this live revocation. No fresh update may rely on
        # the privilege it had when the browser opened the editor.
        async with committed_database.begin() as writer:
            await writer.execute(text("""
                DELETE FROM public.role_privileges rp USING public.assignments a, public.privileges p
                WHERE a.role_id=rp.role_id AND a.user_id=:user AND p.id=rp.privilege_id AND p.code='LLM_PROVIDER_EDIT'
            """), {"user":users[0][0]})
        assert (await api.put(WRITE, headers=editor, json=form)).status_code == 403
        assert (await stored())[0] == next_key

        process.terminate()
        assert process.stderr is not None
        diagnostics = (await asyncio.wait_for(process.stderr.read(), 8)).decode(errors="replace")
        assert await asyncio.wait_for(process.wait(), 8) == 0
        assert all(secret not in diagnostics for secret in (KEY, ROTATED, MANAGEMENT, encrypted, management, next_key, MISPLACED))
