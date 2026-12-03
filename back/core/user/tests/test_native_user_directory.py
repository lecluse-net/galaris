"""Exercise the administration directory on the native listener and live PostgreSQL."""

from datetime import datetime, timezone
from hashlib import sha256
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params, runtime_settings
from core.settings import settings
from core.team import TeamModel, TeamUserModel
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_admin_directory_shows_pending_accounts_and_respects_live_active_role(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "fr")
    password = "Sparrows alongside the northern river"
    password_hash = encrypt_password(password)
    stamp = datetime(2026, 1, 21, 12, 3, 5, 654321, tzinfo=timezone.utc)
    path = "/api/auth/users"
    read_email = "native-directory-reader@example.com"
    create_email = "native-directory-creator@example.com"
    pending_email = "native-directory-pending@example.com"
    digest = sha256(b"synthetic-directory-invitation-never-disclosed").hexdigest()
    avatar = uuid4()
    initial_codes = ("READ_USER", "CREATE_USER", "READ_ASSIGNMENT", "TEAM_ACCESS")
    async with committed_database.begin() as writer:
        codes = {entry.code: entry for entry in await writer.scalars(select(Privilege).where(Privilege.code.in_(initial_codes)))}
        selected = Role(code="synthetic-directory-selected", privileges=[codes[code] for code in initial_codes if code != "CREATE_USER"])
        other_role = Role(code="synthetic-directory-spare", privileges=[codes["READ_USER"], codes["TEAM_ACCESS"]])
        creator_role = Role(code="synthetic-directory-creator", privileges=[codes["CREATE_USER"]])
        first = TeamModel(name="First team", order=1)
        second = TeamModel(name="Second team", order=5)
        archived = TeamModel(name="Archived team", order=0, deleted_at=stamp)
        reader = User(email=read_email, hashed_password=password_hash, is_active=True, language="fr", created_at=stamp)
        creator = User(email=create_email, hashed_password=password_hash, is_active=True, language="fr", created_at=stamp)
        pending = User(email=pending_email, hashed_password=password_hash, display_name="Synthetic directory matching",
                       is_active=False, invitation_pending=True, invitation_digest=digest, invitation_expires_at=stamp,
                       avatar=b"synthetic-avatar-body", avatar_mime_type="image/png", avatar_key=avatar, created_at=stamp)
        inactive = User(email="native-directory-inactive@example.com", hashed_password=password_hash,
                        is_active=False, display_name=pending.display_name, created_at=stamp)
        writer.add_all([selected, other_role, creator_role, first, second, archived, reader, creator, pending, inactive])
        await writer.flush()
        pending_id, inactive_id = pending.id, inactive.id
        first_id, second_id, archived_id = first.id, second.id, archived.id
        selected_id, other_role_id, archived_role_id = selected.id, other_role.id, creator_role.id
        team_access_id = codes["TEAM_ACCESS"].id
        selected_assignment = Assignment(user_id=reader.id, role_id=selected_id, is_default=True)
        writer.add_all([
            selected_assignment,
            Assignment(user_id=reader.id, role_id=other_role.id),
            Assignment(user_id=creator.id, role_id=creator_role.id, is_default=True),
            Assignment(user_id=pending_id, role_id=other_role.id),
            Assignment(user_id=pending_id, role_id=selected_id),
            Assignment(user_id=pending_id, role_id=archived_role_id, deleted_at=stamp),
            Assignment(user_id=inactive_id, role_id=selected_id),
            TeamUserModel(user_id=pending_id, team_id=second_id),
            TeamUserModel(user_id=pending_id, team_id=first_id),
            TeamUserModel(user_id=pending_id, team_id=archived_id),
            TeamUserModel(user_id=inactive_id, team_id=first_id),
        ])
        await writer.flush()
        selected_assignment_id = selected_assignment.id
        await writer.merge(Param(name=Params.DEFAULT_LANGUAGE, value="fr"))

    async with (
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        _standalone(settings.POSTGRES_DB, app_host="http://localhost") as native,
    ):
        async def login(email: str) -> dict[str, str]:
            # Independent browser sessions: a new login with the previous
            # refresh cookie intentionally revokes that browser's old family.
            native.cookies.clear()
            response = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert response.status_code == 200, response.text
            return {"Authorization": f"Bearer {response.json()['access_token']}"}

        async def same(url: str, expected: int, auth: dict[str, str] | None = None, **query: str | int) -> httpx.Response:
            reference = await legacy.get(url, headers=auth, params=query)
            candidate = await native.get(url, headers=auth, params=query)
            assert candidate.status_code == reference.status_code == expected, (candidate.text, reference.text)
            assert candidate.json() == reference.json(), (candidate.text, reference.text)
            assert candidate.headers.get("X-Total-Count") == reference.headers.get("X-Total-Count")
            assert candidate.headers.get("WWW-Authenticate") == reference.headers.get("WWW-Authenticate")
            assert "Set-Cookie" not in candidate.headers
            assert digest not in candidate.text and password_hash not in candidate.text
            return candidate

        await same(path, 401, limit=900)
        read = await login(read_email)
        create = await login(create_email)
        pending_url = f"{path}/{pending_id}"
        account = (await same(pending_url, 200, read)).json()
        assert account == {
            "id": pending_id, "email": pending_email, "display_name": "Synthetic directory matching", "language": None,
            "document_open_mode": "split", "document_library_mode": "folders", "is_active": False,
            "invitation_pending": True, "avatar_url": f"/api/auth/avatars/{avatar}", "created_at": "2026-01-21T12:03:05.654321Z",
        }
        await same(pending_url, 403, create)
        await same(f"{path}/999999", 404, read)
        await same(f"{path}/not-an-id", 422, read)

        filters = {"search": "DIRECTORY matching", "is_active": "false", "sort_by": "display_name", "descending": "true"}
        first_page = await same(path, 200, read, **filters, limit=1, role_id=selected_id, team_id=first_id, include_access="true")
        assert first_page.headers["X-Total-Count"] == "2"
        assert first_page.json() == [{
            **account,
            "assignments": [
                {"id": selected_id, "code": "synthetic-directory-selected", "display_name": None},
                {"id": other_role_id, "code": "synthetic-directory-spare", "display_name": None},
            ],
            "teams": [{"id": first_id, "name": "First team"}, {"id": second_id, "name": "Second team"}],
        }]
        second_page = await same(path, 200, read, **filters, skip=1, limit=1)
        assert second_page.headers["X-Total-Count"] == "2" and [entry["id"] for entry in second_page.json()] == [inactive_id]
        outside = await same(path, 200, read, **filters, skip=2, limit=500)
        assert outside.headers["X-Total-Count"] == "2" and outside.json() == []
        for filter_argument in ({"role_id": archived_role_id}, {"team_id": archived_id}):
            excluded = await same(path, 200, read, **filters, **filter_argument)
            assert excluded.headers["X-Total-Count"] == "0" and excluded.json() == []

        limited = await same(path, 200, create, search=pending_email, include_access="true")
        assert limited.json() == [account]
        await same(path, 403, create, role_id=selected_id)
        await same(path, 403, create, team_id=first_id)

        # A grant in another assigned role must not fill a hole in the signed role.
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(RolePrivilege.role_id == selected_id, RolePrivilege.privilege_id == team_access_id))
        partial = (await same(path, 200, read, search=pending_email, include_access="true")).json()
        assert partial == [{**account, "assignments": first_page.json()[0]["assignments"]}]
        await same(path, 403, read, team_id=first_id)
        invalid = await same(path, 422, read, skip=-1, limit=501, sort_by="unknown", role_id=0, is_active="maybe")
        assert [error["loc"][1] for error in invalid.json()["detail"]] == ["skip", "limit", "sort_by", "role_id", "is_active"]
        async with committed_database.begin() as writer:
            scope = await writer.get(Assignment, selected_assignment_id)
            assert scope is not None
            scope.deleted_at = stamp
        await same(path, 403, read)
        await same(pending_url, 403, read)
