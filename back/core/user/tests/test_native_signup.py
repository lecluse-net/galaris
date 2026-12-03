"""Exercise native signup and its authorization/data effects on PostgreSQL."""

import asyncio
from datetime import datetime
from uuid import uuid4

import jwt
import pytest
from sqlalchemy import func, select

from app.agent import Agent
from app.document.models import Document
from app.share import ShareConfig, ShareEffectiveAccess
from core.authorize import Assignment, Role
from core.http.tests.test_native_http import _standalone
from core.params.consts import Params
from core.params.models import Param
from core.secrets import auth_secret_key
from core.settings import settings
from core.user.models import User, UserRefreshSession


_PASSWORD = "aube-lune-foret-417"


def _signup(email, **fields):
    return {"email": email, "password": _PASSWORD, **fields}


@pytest.mark.asyncio
async def test_native_first_signup_serializes_bootstrap_and_does_not_open_a_session(committed_database):
    async with committed_database.begin() as writer:
        await writer.merge(Param(name="ALLOW_USER_REGISTRATION", value="false"))
    async with _standalone(settings.POSTGRES_DB) as browser:
        initial = await browser.get("/api/auth/registration-status")
        assert initial.json() == {"registration_open": True, "initial_admin_required": True}
        base = {"is_active": False, "language": "fr", "display_name": "Synthetic initial administrator"}
        results = await asyncio.gather(*(
            browser.post("/api/auth/register", json=_signup(f"native-first-{index}@example.com", **base))
            for index in range(2)
        ))
        assert sorted(response.status_code for response in results) == [201, 403]
        created = next(response for response in results if response.status_code == 201)
        assert "Set-Cookie" not in created.headers
        profile = created.json()
        assert set(profile) == {"id", "email", "is_active", "display_name", "language", "invitation_pending",
                                "avatar_url", "document_open_mode", "document_library_mode", "created_at"}
        assert profile["is_active"] is True and profile["invitation_pending"] is False
        assert profile["display_name"] == base["display_name"] and profile["language"] == "fr"
        assert profile["document_open_mode"] == "split" and profile["document_library_mode"] == "folders"

        async with committed_database() as reader:
            assert await reader.scalar(select(func.count(User.id))) == 1
            account = await reader.get(User, profile["id"])
            assert account is not None and account.hashed_password != _PASSWORD
            assert account.created_at == datetime.fromisoformat(profile["created_at"])
            assignment, role = (await reader.execute(
                select(Assignment, Role).join(Role, Role.id == Assignment.role_id)
                .where(Assignment.user_id == account.id)
            )).one()
            assert assignment.is_default is True and role.code == "admin"
            assert await reader.scalar(select(func.count(UserRefreshSession.id))) == 0
            installation_agent = await reader.get(Param, Params.GALARIS_AGENT_ID)
            assert installation_agent is not None and installation_agent.value
            assistant = await reader.get(Agent, int(installation_agent.value))
            assert assistant is not None and assistant.user_id == account.id

        status = await browser.get("/api/auth/registration-status")
        assert status.json() == {"registration_open": False, "initial_admin_required": False}
        login = await browser.post("/api/auth/login-json", json=_signup(profile["email"]))
        assert login.status_code == 200 and "Set-Cookie" in login.headers
        claims = jwt.decode(login.json()["access_token"], auth_secret_key(), algorithms=[settings.ALGORITHM])
        assert claims["role_code"] == "admin" and claims["user_id"] == profile["id"]


@pytest.mark.asyncio
async def test_native_open_signup_preserves_unique_email_and_only_projects_global_document_rights(committed_database):
    async with committed_database.begin() as writer:
        await writer.merge(Param(name="ALLOW_USER_REGISTRATION", value="true"))
    async with _standalone(settings.POSTGRES_DB) as browser:
        administrator = await browser.post("/api/auth/register", json=_signup("document-owner@example.com"))
        assert administrator.status_code == 201, administrator.text
        administrator_id = administrator.json()["id"]
        policies = []
        async with committed_database.begin() as writer:
            for access in (0, 1, 2):
                share = ShareConfig(id=uuid4(), resource_kind="document", global_access=access)
                writer.add(share)
                await writer.flush()
                policies.append(share.id)
                item_id = uuid4()
                writer.add(Document(
                    id=item_id, share=share, owner_user_id=administrator_id,
                    title=f"Synthetic document access {access}", provider_code="native", resource_id=str(item_id),
                    content_hash="0" * 64,
                ))
        # Two presentations of the same normalized identifier cannot each create an account.
        requests = await asyncio.gather(*(
            browser.post("/api/auth/register", json=_signup(email, is_active=False, role_ids=[1]))
            for email in ("visitor@example.com", "Synthetic Name <visitor@EXAMPLE.Com>")
        ))
        assert sorted(response.status_code for response in requests) == [201, 400]
        reader_response = next(response for response in requests if response.status_code == 201)
        duplicate = next(response for response in requests if response.status_code == 400)
        assert "visitor@example.com" in duplicate.json()["detail"]
        reader_id = reader_response.json()["id"]
        assert reader_response.json()["is_active"] is True
        assert "Set-Cookie" not in reader_response.headers
        async with committed_database() as reader:
            assert await reader.scalar(select(func.count(User.id))) == 2
            assert await reader.scalar(select(func.count(Assignment.id)).where(Assignment.user_id == reader_id)) == 0
            rows = dict((await reader.execute(
                select(ShareEffectiveAccess.share_id, ShareEffectiveAccess.can_write)
                .where(ShareEffectiveAccess.user_id == reader_id)
            )).all())
            assert rows == {policies[1]: False, policies[2]: True}
            assert await reader.scalar(select(func.count(UserRefreshSession.id))) == 0

        invalid = await browser.post("/api/auth/register", json=_signup(
            "reserved@example.test", language="zz", password="É" * 40,
        ))
        assert invalid.status_code == 422
        assert "É" * 40 not in invalid.text and '"input"' not in invalid.text
        assert [error["loc"] for error in invalid.json()["detail"]] == [["body", "email"], ["body", "language"], ["body", "password"]]
        login = await browser.post("/api/auth/login-json", json=_signup("visitor@example.com"))
        assert login.status_code == 200
        claims = jwt.decode(login.json()["access_token"], auth_secret_key(), algorithms=[settings.ALGORITHM])
        assert claims["user_id"] == reader_id and "role_id" not in claims

        async with committed_database.begin() as writer:
            await writer.merge(Param(name="HTTP_RATE_LIMIT_PER_MINUTE", value="1"))
        assert (await browser.post("/api/auth/register", json={})).status_code == 422
        assert (await browser.post("/api/auth/register", json=_signup("quota@example.com"))).status_code == 429


@pytest.mark.asyncio
async def test_native_missing_admin_seed_leaves_no_account_and_can_be_retried(committed_database):
    async with committed_database.begin() as writer:
        administrator = await writer.scalar(select(Role).where(Role.code == "admin"))
        assert administrator is not None
        role_id = administrator.id
        administrator.code = "synthetic-unavailable-admin"
    payload = _signup("retry-bootstrap@example.com")
    async with _standalone(settings.POSTGRES_DB) as browser:
        failed = await browser.post("/api/auth/register", json=payload)
        assert failed.status_code == 500 and "Set-Cookie" not in failed.headers
        status = await browser.get("/api/auth/registration-status")
        assert status.json() == {"registration_open": True, "initial_admin_required": True}
        async with committed_database.begin() as writer:
            assert await writer.scalar(select(func.count(User.id))) == 0
            assert await writer.scalar(select(func.count(Assignment.id))) == 0
            admin = await writer.get(Role, role_id)
            assert admin is not None
            admin.code = "admin"
        retried = await browser.post("/api/auth/register", json=payload)
        assert retried.status_code == 201, retried.text
