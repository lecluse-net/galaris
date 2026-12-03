"""Replay the Team frontend reads through the original and the standalone routers."""

from datetime import datetime, timezone
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.team.models import Team, TeamUser
from core.user import UserModel
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_team_reads_preserve_directory_and_live_role_scope(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic team read password 37"
    password_hash = encrypt_password(password)
    avatar = uuid4()
    now = datetime.now(timezone.utc)
    async with committed_database.begin() as writer:
        team_access = (await writer.scalars(select(Privilege).where(Privilege.code == "TEAM_ACCESS"))).one()
        read_user = (await writer.scalars(select(Privilege).where(Privilege.code == "READ_USER"))).one()
        team_reader = Role(code="synthetic-team-native-reader", privileges=[team_access])
        directory_reader = Role(code="synthetic-team-native-directory", privileges=[read_user])
        empty_role = Role(code="synthetic-team-native-empty")
        people = [
            UserModel(email="team-native-reader@example.com", hashed_password=password_hash,
                      display_name="Team Native Reader", is_active=True, avatar_key=avatar, avatar_mime_type="image/png"),
            UserModel(email="team-native-directory@example.com", hashed_password=password_hash,
                      display_name="", is_active=True, avatar_key=uuid4()),
            UserModel(email="team-native-plain@example.com", hashed_password=password_hash, is_active=True),
            UserModel(email="team-native-inactive@example.com", hashed_password=password_hash,
                      display_name="Team Native Inactive", is_active=False),
            UserModel(email="team-native-unassigned@example.com", hashed_password=password_hash, is_active=True),
        ]
        reader, directory, plain, inactive, unassigned = people
        writer.add_all([team_reader, directory_reader, empty_role, *people])
        await writer.flush()
        grant = Assignment(user_id=reader.id, role_id=team_reader.id, is_default=True)
        writer.add_all([
            grant,
            Assignment(user_id=reader.id, role_id=directory_reader.id),
            Assignment(user_id=directory.id, role_id=directory_reader.id, is_default=True),
            Assignment(user_id=plain.id, role_id=empty_role.id, is_default=True),
        ])
        small = Team(name="Synthetic Zulu", description="Small team", order=1, manager_user_id=reader.id)
        large = Team(name="Synthetic Alpha", description="Four people", order=1, manager_user_id=inactive.id)
        empty = Team(name="Synthetic Empty", order=2)
        retired = Team(name="Synthetic Former", order=0, deleted_at=now)
        # Equal-order team list resolves by name, while selection resolves by ID.
        writer.add(small)
        await writer.flush()
        writer.add_all([large, empty, retired])
        await writer.flush()
        writer.add_all(
            TeamUser(team_id=team.id, user_id=person.id)
            for team, members in (
                (large, [inactive, plain, reader, directory]), (small, [inactive, directory, reader]), (retired, [reader]),
            )
            for person in members
        )
        await writer.flush()
        grant_id = grant.id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(account: UserModel) -> dict[str, str]:
            native.cookies.clear()
            response = await native.post("/api/auth/login-json", json={"email": account.email, "password": password})
            assert response.status_code == 200, response.text
            return {"Authorization": f"Bearer {response.json()['access_token']}"}

        async def same(path: str, expected: int, headers: dict[str, str] | None = None,
                       **params: str | int) -> httpx.Response:
            rust = await native.get(path, params=params, headers=headers)
            python = await legacy.get(path, params=params, headers=headers)
            assert rust.status_code == python.status_code == expected, (rust.text, python.text)
            assert rust.json() == python.json(), (rust.text, python.text)
            assert "Set-Cookie" not in rust.headers
            return rust

        access = await login(reader)
        directory_access = await login(directory)
        self_access = await login(plain)
        base = "/api/teams"
        humans = f"{base}/humans"
        selection = f"{base}/human-selection"
        members = f"{base}/{small.id}/humans"
        for path in (base, humans, selection, members):
            await same(path, 401)
        for path in (base, humans, members):
            await same(path, 403, self_access)
            await same(path, 403, directory_access)

        reader_info = {"id": reader.id, "label": "Team Native Reader", "active": True,
                       "avatar_url": f"/api/auth/avatars/{avatar}"}
        directory_info = {"id": directory.id, "label": directory.email, "active": True, "avatar_url": None}
        inactive_info = {"id": inactive.id, "label": "Team Native Inactive", "active": False, "avatar_url": None}
        fixture_members = [reader_info, directory_info, inactive_info]
        listing = (await same(base, 200, access)).json()
        fixture_ids = {small.id, large.id, empty.id, retired.id}
        assert [row["id"] for row in listing if row["id"] in fixture_ids] == [large.id, small.id, empty.id]
        by_id = {row["id"]: row for row in listing}
        assert by_id[small.id] == {"id": small.id, "name": small.name, "description": small.description, "order": 1,
                                   "human_count": 3, "human_members": fixture_members,
                                   "manager": reader_info, "manager_user_id": reader.id}
        assert by_id[large.id]["human_count"] == 4 and by_id[large.id]["human_members"] == []
        assert by_id[large.id]["manager"] == inactive_info
        assert by_id[empty.id]["human_count"] == 0 and by_id[empty.id]["manager"] is None
        filtered = (await same(base, 200, access, user_id=inactive.id)).json()
        assert filtered == [by_id[large.id], by_id[small.id]]
        assert (await same(base, 200, access, user_id=unassigned.id)).json() == []
        assert (await same(members, 200, access)).json() == fixture_members
        assert (await same(f"{base}/{empty.id}/humans", 200, access)).json() == []
        assert (await same(f"{base}/{retired.id}/humans", 404, access)).json() == {"detail": "Team not found"}

        found = (await same(humans, 200, access, search="  TeAM-nAtiVE  ")).json()
        assert [person["id"] for person in found] == [person.id for person in people]
        assert found[0] == reader_info and found[1] == directory_info and found[3] == inactive_info
        limited = (await same(humans, 200, access, search="team-native", limit=3, active_only="YeS")).json()
        assert [person["id"] for person in limited] == [reader.id, directory.id, plain.id]
        assert (await same(humans, 200, access, search="synthetic-absent")).json() == []
        for path, invalid in ((base, {"user_id": 0}), (f"{base}/not-a-team/humans", {}),
                              (humans, {"search": "é" * 201, "limit": 501, "active_only": "perhaps"}),
                              (selection, {"self_only": "perhaps"})):
            response = await same(path, 422, access, **invalid)
            assert all(set(error) == {"loc", "type", "msg"} for error in response.json()["detail"])

        all_people = (await same(selection, 200, access)).json()
        assert (await same(selection, 200, directory_access)).json() == all_people
        selected = {person["id"]: person["teams"] for person in all_people}
        assert inactive.id not in selected and selected[unassigned.id] == []
        assert selected[reader.id] == [
            {"id": small.id, "name": small.name, "order": 1},
            {"id": large.id, "name": large.name, "order": 1},
        ]
        assert (await same(selection, 200, access, self_only="true")).json() == [
            {"id": reader.id, "teams": selected[reader.id]},
        ]
        assert (await same(selection, 200, self_access)).json() == [{"id": plain.id, "teams": selected[plain.id]}]
        # The create route is mounted, but directory access still cannot write.
        attempted = {"name": "Synthetic read-only attempt", "manager_user_id": reader.id}
        native_denial = await native.post(base, json=attempted, headers=access)
        legacy_denial = await legacy.post(base, json=attempted, headers=access)
        assert native_denial.status_code == legacy_denial.status_code == 403
        assert native_denial.json() == legacy_denial.json()

        async with committed_database.begin() as writer:
            assignment = await writer.get(Assignment, grant_id)
            assert assignment is not None
            assignment.deleted_at = now
        # Same access token and another live directory role do not widen the selected role.
        for path in (base, humans, members):
            await same(path, 403, access)
        assert (await same(selection, 200, access)).json() == [{"id": reader.id, "teams": selected[reader.id]}]
