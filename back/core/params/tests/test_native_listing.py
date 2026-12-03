"""Compatibility of the mounted Params read path on committed PostgreSQL."""

from datetime import datetime, timezone
from pathlib import Path
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import select

from core import settings
from core.authorize.models import Assignment, Privilege, Role
from core.database import get_db_session
from core.database import middleware as database_middleware
from core.native_runtime import RuntimeFeature, runtime_binary
from core.params import native_listing, params_service
from core.params.consts import INTERNAL_PARAMS, Params
from core.params.models import Param
from core.params.native_catalog import render_native_catalog
from core.user import token_service
from core.user.auth_service import create_access_token
from core.user.models import User
from core.util import encrypt_value


def test_catalogue_is_generated_from_all_declared_parameter_policies() -> None:
    path = Path(__file__).resolve().parents[1] / "native_catalog.json"
    assert path.read_text(encoding="utf-8") == render_native_catalog()


async def _reader(
    codes: list[str], *, other_role_with: str | None = None, api_token: bool = False,
) -> tuple[dict[str, str], int]:
    suffix = uuid4().hex
    async with get_db_session() as db:
        privileges = list(await db.scalars(select(Privilege).where(Privilege.code.in_(codes))))
        assert {privilege.code for privilege in privileges} == set(codes)
        role = Role(code=f"params-probe-{suffix}", privileges=privileges)
        user = User(email=f"params-probe-{suffix}@example.test", hashed_password="unused", is_active=True)
        db.add_all((user, role))
        await db.flush()
        assignment = Assignment(user_id=user.id, role_id=role.id, is_default=True)
        db.add(assignment)
        if other_role_with is not None:
            privilege = await db.scalar(select(Privilege).where(Privilege.code == other_role_with))
            assert privilege is not None
            other_role = Role(code=f"params-probe-other-{suffix}", privileges=[privilege])
            db.add(other_role)
            await db.flush()
            db.add(Assignment(user_id=user.id, role_id=other_role.id, is_default=False))
        await db.flush()
        if api_token:
            _, token = await token_service.create_token_for_user(user.id)
        else:
            token = create_access_token({"sub": user.email, "user_id": user.id, "role_id": role.id})
        return {"Authorization": f"Bearer {token}"}, assignment.id


@pytest.mark.asyncio
async def test_mounted_native_listing_masks_secrets_and_uses_live_grants_and_prompt_fingerprints(
    committed_database, monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    binary = runtime_binary(RuntimeFeature.PARAMS_LIST)
    assert binary is not None
    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    headers, assignment_id = await _reader(
        ["DREAM_CONFIG_ACCESS", "LOG_CONFIG_EDIT"], other_role_with="LANGUAGE_CONFIG_ACCESS",
    )
    restricted, _ = await _reader(["LANGUAGE_CONFIG_ACCESS"], api_token=True)
    denied, _ = await _reader([])
    prompt_name = Params.AI_TOPIC_CONTINUITY_SYSTEM_PROMPT
    matching_name = Params.AI_TOPIC_RESOLUTION_SYSTEM_PROMPT
    follower_name = Params.AI_MEMORY_EXTRACTION_SYSTEM_PROMPT
    secret_name = Params.LOGFIRE_TOKEN
    secret = "synthetic-parameter-never-in-response"
    async with get_db_session() as db:
        prompt = await db.get(Param, prompt_name)
        matching = await db.get(Param, matching_name)
        follower = await db.get(Param, follower_name)
        secret_param = await db.get(Param, secret_name)
        assert prompt is not None and matching is not None and follower is not None and secret_param is not None
        prompt.value, prompt.default_digest = "Custom continuity guidance", "retired-default"
        matching.value, matching.default_digest = "Current custom guide", params_service.prompt_default_digest(matching_name)
        follower.value, follower.default_digest = None, params_service.prompt_default_digest(follower_name)
        secret_param.value = encrypt_value(secret)

    async with httpx.AsyncClient(
        transport=httpx.ASGITransport(app=app), base_url="http://localhost",
    ) as client:
        path = "/api/params"
        # Compare the same committed rows and identity with the prior HTTP implementation.
        with monkeypatch.context() as legacy:
            legacy.setattr(native_listing, "binary_for", lambda _session: None)
            expected = await client.get(path, headers=headers)
        assert expected.status_code == 200

        calls = 0
        native_list = native_listing.list_parameters

        async def counted(*args, **kwargs):
            nonlocal calls
            calls += 1
            return await native_list(*args, **kwargs)

        monkeypatch.setattr(native_listing, "list_parameters", counted)
        response = await client.get(path, headers=headers)
        assert calls == 1
        assert response.status_code == 200 and response.json() == expected.json()
        assert secret not in response.text
        rows = {row["name"]: row for row in response.json()["params"]}
        assert INTERNAL_PARAMS.isdisjoint(rows)
        assert rows[secret_name] == {
            "name": secret_name, "value": None, "secret": True, "configured": True, "prompt": None,
        }
        assert rows[prompt_name]["prompt"]["default_changed"]
        assert rows[matching_name]["prompt"]["customized"] and not rows[matching_name]["prompt"]["default_changed"]
        assert not rows[follower_name]["configured"]
        assert rows[follower_name]["value"] == rows[follower_name]["prompt"]["default_value"]
        assert Params.DEFAULT_LANGUAGE not in rows
        response = await client.get(path, headers=restricted)
        assert calls == 2 and response.status_code == 200
        assert {row["name"] for row in response.json()["params"]} == {Params.DEFAULT_LANGUAGE, Params.LOCALIZATION}
        assert (await client.get(path, headers=denied)).status_code == 403
        assert (await client.get(path)).status_code == 401
        assert calls == 2

        # A concurrent revocation between the Python guard and native projection
        # is re-evaluated in SQLx, including this signed/default role's assignment.
        async def revoke_and_list(*args, **kwargs):
            async with get_db_session() as db:
                assignment = await db.get(Assignment, assignment_id)
                assert assignment is not None
                assignment.deleted_at = datetime.now(timezone.utc)
            return await counted(*args, **kwargs)

        monkeypatch.setattr(native_listing, "list_parameters", revoke_and_list)
        forbidden = await client.get(path, headers=headers)
        assert calls == 3 and forbidden.status_code == 403
        assert secret not in forbidden.text
