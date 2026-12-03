"""Model choices in the existing user editor are saved with the account."""

import asyncio
from datetime import datetime, timezone

import httpx
import pytest
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.llm import LLM, LLMProvider
from app.llm.profile_models import LlmProfile, UserLlmPreferences
from core.authorize.models import Assignment, Privilege, Role
from core.database import middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User, UserRefreshSession
from core.user.user_service import encrypt_password


_PASSWORD = "Synthetic account model selector 125!"
_DEFAULT = {"profile_id": None, "voice_llm_id": None, "voice_mode": "tts", "voice_code": None}


@pytest.mark.asyncio
async def test_user_editor_loads_and_atomically_replaces_the_registered_models_section(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(middleware, "AsyncSessionLocal", committed_database)
    hits = 0

    async def observe_provider(_reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        nonlocal hits
        hits += 1
        writer.close()
        await writer.wait_closed()

    async with await asyncio.start_server(observe_provider, "127.0.0.1", 0) as listener:
        port = listener.sockets[0].getsockname()[1]
        hashed = encrypt_password(_PASSWORD)
        async with committed_database.begin() as writer:
            codes = ("READ_USER", "UPDATE_USER")
            grants = {item.code: item for item in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
            role_read = Role(code="synthetic-admin-models-read", privileges=[grants["READ_USER"]])
            role_edit = Role(code="synthetic-admin-models-edit", privileges=[grants["UPDATE_USER"]])
            manager, member, peer = [
                User(email=f"admin-model-settings-{label}@example.com", display_name=label, is_active=True,
                     language="fr", hashed_password=hashed)
                for label in ("manager", "member", "peer")
            ]
            first = LlmProfile(code="synthetic-admin-models-old", label="Before")
            second = LlmProfile(code="synthetic-admin-models-next", label="After")
            active = LLMProvider(name="No provider call expected", provider_type="openai_compatible",
                                 base_url=f"http://127.0.0.1:{port}/v1", is_active=True)
            dormant = LLMProvider(name="Inactive provider", provider_type="openai_compatible",
                                  base_url=f"http://127.0.0.1:{port}/v1", is_active=False)

            def model(provider: LLMProvider, name: str, capability: str) -> LLM:
                return LLM(provider=provider, code=f"admin-form-{name}", label=name, llm_name=name,
                           primary_capability=capability, service_capabilities=[capability])

            voice = model(active, "tts", "speech")
            realtime = model(active, "realtime", "realtime_conversation")
            inactive = model(dormant, "inactive", "speech")
            archived = model(active, "archived", "speech")
            archived.deleted_at = datetime.now(timezone.utc)
            writer.add_all([manager, member, peer, role_read, role_edit, first, second, voice, realtime, inactive, archived])
            await writer.flush()
            writer.add_all([
                Assignment(user_id=manager.id, role_id=role_read.id, is_default=True),
                Assignment(user_id=manager.id, role_id=role_edit.id, is_default=False),
                UserLlmPreferences(user_id=member.id, profile_id=first.id, voice_mode="tts", voice_llm_id=voice.id),
                UserLlmPreferences(user_id=peer.id, profile_id=first.id, voice_mode="tts", voice_llm_id=voice.id),
            ])
            member_id, peer_id, edit_id = member.id, peer.id, role_edit.id
            before_choice = {**_DEFAULT, "profile_id": first.id, "voice_llm_id": voice.id}
            sentinel = "synthetic-sensitive-input-do-not-echo"
            new_choice = {"profile_id": second.id, "voice_llm_id": realtime.id,
                          "voice_mode": "realtime", "voice_code": f"voice:{sentinel}"}

        account = f"/api/auth/users/{member_id}"
        preferences = f"/api/llm/users/{member_id}/preferences"
        peer_preferences = f"/api/llm/users/{peer_id}/preferences"
        missing = "/api/llm/users/2147483647/preferences"
        changed_account = {"email": member.email, "display_name": "Edited member", "is_active": True}
        unauthorized_patch = {**changed_account, "settings": {"models": new_choice}}

        async with (
            _standalone(settings.POSTGRES_DB) as native,
            httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        ):
            async def login(address: str) -> tuple[dict[str, str], str]:
                native.cookies.clear()
                response = await native.post("/api/auth/login-json", json={"email": address, "password": _PASSWORD})
                assert response.status_code == 200
                cookie = response.cookies.get(settings.AUTH_REFRESH_COOKIE_NAME)
                assert cookie is not None
                native.cookies.clear()
                return {"Authorization": f"Bearer {response.json()['access_token']}"}, cookie

            async def read_both(url: str, headers: dict[str, str], status: int) -> httpx.Response:
                actual = await native.get(url, headers=headers)
                expected = await legacy.get(url, headers=headers)
                assert actual.status_code == expected.status_code == status, (actual.text, expected.text)
                assert actual.json() == expected.json()
                return actual

            read_only, cookie = await login(manager.email)
            actor, _ = await login(member.email)
            issued = await native.post("/api/auth/me/tokens", headers=read_only, json={"label": "Synthetic admin API token"})
            assert issued.status_code == 201
            personal = {"Authorization": f"Bearer {issued.json()['token']}"}
            await read_both(preferences, {"Cookie": f"{settings.AUTH_REFRESH_COOKIE_NAME}={cookie}"}, 401)
            await read_both(preferences, personal, 403)
            await read_both(preferences, actor, 403)
            await read_both(missing, read_only, 404)
            await read_both("/api/llm/users/not-an-account/preferences", read_only, 422)
            await read_both("/api/llm/users/unparseable/preferences", read_only, 422)
            assert (await read_both(preferences, read_only, 200)).json() == before_choice
            assert (await native.put(account, headers=read_only, json=unauthorized_patch)).status_code == 403
            assert (await native.put(account, headers=personal, json=unauthorized_patch)).status_code == 403

            switched = await native.post("/api/authorize/switch-role", headers=read_only, json={"role_id": edit_id})
            assert switched.status_code == 200
            edit = {"Authorization": f"Bearer {switched.json()['access_token']}"}
            assert (await read_both(preferences, edit, 200)).json() == before_choice
            assert (await native.put(preferences, headers=edit, json=new_choice)).status_code == 405
            options = await native.get("/api/llm/me/options?include_native_voices=false", headers=edit)
            assert options.status_code == 200
            assert second.id in {entry["id"] for entry in options.json()["profiles"]}
            assert voice.id in {entry["id"] for entry in options.json()["voices"]}

            for invalid in (None, {"models": None}):
                payload = {**changed_account, "settings": invalid}
                expected = await legacy.put(account, headers=edit, json=payload)
                actual = await native.put(account, headers=edit, json=payload)
                assert actual.status_code == expected.status_code == 422
                assert actual.json() == expected.json()

            before = (await native.get(account, headers=edit)).json()
            assert before["display_name"] == "member"
            for index, (bad_choice, reason) in enumerate([
                ({"profile_id": 2147483647}, "Ce profil LLM"),
                ({"voice_llm_id": inactive.id}, "voix de synthèse active"),
                ({"voice_llm_id": archived.id}, "voix de synthèse active"),
                ({"voice_llm_id": realtime.id, "voice_mode": "tts"}, "voix de synthèse active"),
                ({"voice_mode": None}, None),
                ({"voice_code": sentinel}, None),
                ({"voice_llm_id": realtime.id, "voice_mode": "realtime", "voice_code": " "}, None),
                ({"api_key": sentinel}, None),
            ]):
                # The failing LLM validation runs after account/projection
                # changes. Even those and the browser credential must survive.
                payload: dict[str, object] = {
                    "display_name": "Must not save", "is_active": False, "language": "en",
                    "settings": {"models": bad_choice},
                }
                if index == 0:
                    payload["password"] = "Synthetic password that must roll back 752!"
                expected = await legacy.put(account, headers=edit, json=payload)
                actual = await native.put(account, headers=edit, json=payload)
                assert actual.status_code == expected.status_code == 400
                assert sentinel not in actual.text
                if reason is not None:
                    assert actual.json() == expected.json()
                    assert reason in actual.json()["detail"]
                assert (await native.get(account, headers=edit)).json() == before
                assert (await native.get("/api/auth/me", headers=actor)).status_code == 200
                assert (await native.get(preferences, headers=edit)).json() == before_choice

            updated = await native.put(account, headers=edit, json={
                **changed_account, "settings": {"models": {**new_choice, "voice_code": f"  {new_choice['voice_code']}  "}},
            })
            assert updated.status_code == 200 and updated.json() == {**before, **changed_account}
            assert sentinel not in updated.text
            assert (await read_both(preferences, edit, 200)).json() == new_choice
            assert (await read_both(peer_preferences, edit, 200)).json() == before_choice

            # Neither absence nor an empty outer section may wipe existing
            # settings. A present inner section is a full replacement.
            for patch in ({"display_name": "Leave models alone"}, {"settings": {}}):
                assert (await native.put(account, headers=edit, json=patch)).status_code == 200
                assert (await native.get(preferences, headers=edit)).json() == new_choice
            reset = await native.put(account, headers=edit, json={"settings": {"models": {"profile_id": second.id}}})
            assert reset.status_code == 200
            assert (await native.get(preferences, headers=edit)).json() == {**_DEFAULT, "profile_id": second.id}
            for clear in ({"profile_id": None, "voice_llm_id": None, "voice_code": None}, {}):
                assert (await native.put(account, headers=edit, json={"settings": {"models": clear}})).status_code == 200
                assert (await read_both(preferences, edit, 200)).json() == _DEFAULT
            deactivated = await native.put(account, headers=edit, json={
                "is_active": False, "settings": {"models": {"profile_id": second.id}},
            })
            assert deactivated.status_code == 200 and deactivated.json()["is_active"] is False
            assert (await native.get("/api/auth/me", headers=actor)).status_code == 401
            assert (await read_both(preferences, edit, 200)).json() == {**_DEFAULT, "profile_id": second.id}
            assert (await native.get(peer_preferences, headers=edit)).json() == before_choice

    async with committed_database() as db:
        member_row = await db.get(User, member_id)
        assert member_row is not None
        assert member_row.hashed_password == hashed and member_row.auth_version == 1
        revoked = await db.scalar(select(UserRefreshSession.revoked_at).where(UserRefreshSession.user_id == member_id))
        assert revoked is not None
        assert await db.scalar(text(
            "SELECT count(*) FROM public.llm_calls WHERE user_id=:id OR requester_user_id=:id"
        ), {"id": member_id}) == 0
    assert hits == 0
