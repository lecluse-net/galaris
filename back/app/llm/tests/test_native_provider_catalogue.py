"""Verify the assembled provider picker without making an upstream call."""

from datetime import datetime, timezone
from typing import Any

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.llm.provider_models import LLM, LLMProvider
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password
from core.util.encryption import encrypt_value


_PATH = "/api/llm-providers/catalog"
_PASSWORD = "Synthetic account for the provider catalogue purple notebook 51"
_CREDENTIAL = "Synthetic provider credential from another ledger"
_POISON = "Synthetic historical credential in the wrong field"
_CREATED = datetime(2026, 1, 15, 11, 45, 37, 123456, tzinfo=timezone.utc)
_UPDATED = datetime(2026, 2, 1, 10, 0, tzinfo=timezone.utc)


@pytest.mark.asyncio
async def test_native_provider_catalogue_matches_order_and_only_exposes_safe_metadata(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    encrypted = encrypt_value(_CREDENTIAL)
    async with committed_database.begin() as writer:
        allowed = (await writer.scalars(select(Privilege).where(Privilege.code == "LLM_MODEL_ACCESS"))).one()
        unrelated = (await writer.scalars(select(Privilege).where(Privilege.code == "PERMISSION_ACCESS"))).one()
        reader = Role(code="synthetic-provider-picker-reader", privileges=[allowed])
        absent = Role(code="synthetic-provider-picker-deny", privileges=[unrelated])
        password = encrypt_password(_PASSWORD)
        owner = User(email="provider-catalogue-owner@example.com", display_name="Synthetic Maya",
                     hashed_password=password, is_active=True)
        denied = User(email="provider-catalogue-denied@example.com", display_name="Synthetic André",
                      hashed_password=password, is_active=True)
        inactive = User(email="provider-catalogue-inactive@example.com", display_name="Excluded synthetic",
                        hashed_password=password, is_active=False)
        unnamed = User(email="provider-catalogue-unnamed@example.com", display_name="",
                       hashed_password=password, is_active=True, invitation_pending=True)
        writer.add_all([owner, denied, inactive, unnamed, reader, absent])
        await writer.flush()
        reader_id, grant_id = reader.id, allowed.id
        writer.add_all([Assignment(user_id=owner.id, role_id=reader.id, is_default=True),
                        Assignment(user_id=denied.id, role_id=absent.id, is_default=True),
                        Assignment(user_id=denied.id, role_id=reader.id)])
        azure = LLMProvider(name="Synthetic Azure historical name", catalog_code="azure-speech",
                            provider_type="azure_speech", base_url="https://azure.example.test/speech",
                            api_key=encrypted, configuration={"region": "westeurope"}, is_active=False,
                            created_at=_CREATED, updated_at=_UPDATED)
        codex = LLMProvider(name="Synthetic personal subscription", catalog_code="openai-codex",
                            provider_type="openai_codex", base_url="https://codex.example.test",
                            oauth_credentials=encrypted, user_id=owner.id,
                            subscription_acknowledged=True, max_concurrent_calls=0)
        ollama = LLMProvider(name="A synthetic local Ollama", provider_type="ollama",
                             base_url="http://127.0.0.1:11434", api_key="",
                             configuration={"tts_model": "local-model"})
        compatible = LLMProvider(name="B synthetic compatible", provider_type="openai_compatible",
                                 base_url="https://custom.example.test/v1?api-version=2", api_key=encrypted,
                                 transcription_base_url="https://speech.example.test/v1",
                                 management_api_key=encrypted, max_concurrent_calls=4,
                                 configuration={"arbitrary_public": {"sample": [True, "value"]}})
        quota = LLMProvider(name="C synthetic custom quota", provider_type="openrouter",
                            base_url="https://quota.example.test/v1")
        archived = LLMProvider(name="Excluded archived synthetic provider", catalog_code="azure-speech",
                               provider_type="azure_speech", base_url="https://retired.example.test",
                               deleted_at=_UPDATED)
        retired_plugin = LLMProvider(name="Excluded inactive plugin metadata", catalog_code="synthetic-removed-plugin",
                                     base_url="https://removed.example.test")
        writer.add_all([compatible, quota, codex, azure, archived, retired_plugin, ollama])
        await writer.flush()
        writer.add(LLM(llm_provider_id=compatible.id, code="synthetic-model-outside-picker",
                       llm_name="Synthetic API model name outside picker", label="Synthetic configured model",
                       resource_type="model"))
        compatibility_id, azure_id, codex_id, ollama_id, quota_id = [
            row.id for row in (compatible, azure, codex, ollama, quota)
        ]
        inactive_id, unnamed_id = inactive.id, unnamed.id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                          base_url="http://localhost") as legacy,
    ):
        async def sign_in(user: User) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email": user.email, "password": _PASSWORD})
            assert signed.status_code == 200, signed.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        actor, restricted = [await sign_in(user) for user in (owner, denied)]

        async def same(headers: dict[str, str], status: int = 200) -> Any:
            old = await legacy.get(_PATH, headers=headers)
            new = await native.get(_PATH, headers=headers)
            assert old.status_code == new.status_code == status, (old.text, new.text)
            assert old.json() == new.json(), (old.text, new.text)
            assert encrypted not in new.text and _CREDENTIAL not in new.text
            return new.json()

        result = await same(actor)
        cards = {card["key"]: card for card in result["items"]}
        assert result["items"][-3:] == [cards[f"custom:{key}"] for key in (ollama_id, compatibility_id, quota_id)]
        azure_card = cards["catalog:azure-speech"]
        assert azure_card["connection"]["id"] == azure_id and azure_card["connection"]["is_active"] is False
        assert azure_card["connection"]["created_at"] == "2026-01-15T11:45:37.123456Z"
        assert azure_card["connection"]["updated_at"] == "2026-02-01T10:00:00Z"
        assert azure_card["connection"]["configuration"] == {"region": "westeurope"}
        codex_card = cards["catalog:openai-codex"]
        assert codex_card["connection"]["id"] == codex_id and codex_card["connection"]["oauth_connected"] is True
        assert codex_card["connection"]["user_id"] == owner.id and codex_card["connection"]["max_concurrent_calls"] == 0
        local = cards[f"custom:{ollama_id}"]
        assert local["supports_model_management"] and local["default_max_concurrent_calls"] == 1
        assert local["connection"]["api_key_configured"] is False
        custom = cards[f"custom:{compatibility_id}"]
        assert custom["connection"]["api_key_configured"] and custom["connection"]["management_api_key_configured"]
        assert custom["connection"]["configuration"] == {"arbitrary_public": {"sample": [True, "value"]}}
        assert custom["connection"]["transcription_base_url"] == "https://speech.example.test/v1"
        assert cards[f"custom:{quota_id}"]["supports_quota"] is True
        assert "catalog:synthetic-removed-plugin" not in cards and "retired.example.test" not in repr(result)
        assert "synthetic-model-outside-picker" not in repr(result)
        assert {"id": unnamed_id, "label": "provider-catalogue-unnamed@example.com"} in result["users"]
        assert inactive_id not in {user["id"] for user in result["users"]}
        assert result["active_user_count"] == len(result["users"])
        await same({}, 401)
        await same(restricted, 403)

        # Older rows can contain credentials outside the dedicated columns.
        # The old response passes arbitrary configuration and endpoints through;
        # verify the stronger native protection separately from the oracle.
        configuration = {
            "arbitrary_public": {"nested": ["plain", f"Bearer {_POISON}"]},
            "managementApiKey": _POISON,
            "headers": {"X-Mode": "public", "Authorization": _POISON},
            "legacy_setting": encrypted,
        }
        endpoint = "https://synthetic-user:synthetic-url-password@unsafe.example.test/v1?api_version=2&api_key=synthetic-query-token"
        async with committed_database.begin() as writer:
            raw = await writer.get(LLMProvider, compatibility_id)
            assert raw is not None
            raw.base_url = endpoint
            raw.configuration = configuration
        screened = await native.get(_PATH, headers=actor)
        assert screened.status_code == 200, screened.text
        assert all(secret not in screened.text for secret in (
            encrypted, _CREDENTIAL, _POISON, "synthetic-user", "synthetic-url-password", "synthetic-query-token",
        ))
        clean = next(card for card in screened.json()["items"] if card["key"] == f"custom:{compatibility_id}")
        assert clean["default_base_url"] == clean["connection"]["base_url"] == "https://unsafe.example.test/v1?api_version=2"
        assert clean["connection"]["configuration"] == {
            "arbitrary_public": {"nested": ["plain", None]},
            "headers": {"X-Mode": "public"}, "legacy_setting": None,
        }
        async with committed_database.begin() as writer:
            raw = await writer.get(LLMProvider, compatibility_id)
            assert raw is not None and raw.base_url == endpoint and raw.configuration == configuration
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == reader_id, RolePrivilege.privilege_id == grant_id,
            ))
        await same(actor, 403)
