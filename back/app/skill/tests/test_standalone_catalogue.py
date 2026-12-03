"""The browser can browse and open a generic Skill without activating it."""

from contextlib import contextmanager
from datetime import datetime, timezone
from pathlib import Path
import shutil
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select

from app.agent.models import Agent, AgentTeam, Title
from app.skill.models import Skill, SkillCategory
from core.authorize import Assignment, Privilege, Role
from core.authorize.models import RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.team import TeamModel, TeamUserModel
from core.user.models import User
from core.user.user_service import encrypt_password


ROOT = "/api/skills"


@contextmanager
def _package(code, files):
    root = Path(settings.GALARIS_SKILLS_ROOT)
    assert root == Path("/data/skills") and settings.POSTGRES_DB.startswith("test_concurrency_")
    package = root / code
    package.mkdir()
    try:
        for path, body in files.items():
            target = package / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(body)
        yield package
    finally:
        shutil.rmtree(package)


@pytest.mark.asyncio
async def test_standalone_skill_catalogue_keeps_browser_reads_live_and_read_only(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    signature = uuid4().hex[:8]
    key = f"synthetic-stars-{signature}"
    bad_key = f"synthetic-invalid-{signature}"
    absent_key = f"synthetic-absent-{signature}"
    archived_key = f"synthetic-retired-{signature}"
    credentials = "Synthetic evidence of the stars 32"
    stamp = datetime(2026, 9, 10, tzinfo=timezone.utc)
    source = (f"---\r\nname: {key}\r\ndescription: >-\r\n  Noter les étoiles\r\n  et les trajectoires.\r\n---"
              "\r\n\r\n# Horizon synthétique\r\n").encode()
    note = "Récit d’observation.\n".encode()

    async with committed_database.begin() as writer:
        privileges = {item.code: item for item in (await writer.scalars(select(Privilege).where(
            Privilege.code.in_(["SKILL_ACCESS", "SKILL_EDIT", "SKILL_ASSIGN", "AGENT_MANAGE_ALL"]),
        ))).all()}
        read_role = Role(code=f"fixture-skill-reader-{signature}", privileges=[privileges["SKILL_ACCESS"]])
        edit_role = Role(code=f"fixture-skill-edit-{signature}", privileges=[privileges["SKILL_EDIT"]])
        assign_role = Role(code=f"fixture-skill-assign-{signature}", privileges=[privileges["SKILL_ASSIGN"]])
        broader = Role(code=f"fixture-agent-admin-{signature}", privileges=[privileges["AGENT_MANAGE_ALL"]])
        writer.add_all([read_role, edit_role, assign_role, broader])
        subjects = {}
        for access, role in (("read", read_role), ("edit", edit_role), ("assign", assign_role), ("none", broader)):
            subject = User(email=f"fixture-{access}-{signature}@example.com", is_active=True, language="fr",
                           hashed_password=encrypt_password(credentials))
            writer.add(subject)
            await writer.flush()
            writer.add(Assignment(user_id=subject.id, role_id=role.id, is_default=True))
            subjects[access] = subject
        # A manager privilege on an unselected role must not widen the picker.
        writer.add(Assignment(user_id=subjects["read"].id, role_id=broader.id))
        title = Title(label="Synthetic Skill title", gender="X")
        team = TeamModel(name="Synthetic Skill dialogue team")
        writer.add_all([title, team])
        await writer.flush()
        owned = Agent(user_id=subjects["read"].id, code=f"fixture-skill-owner-{signature}", title_id=title.id,
                      first_name="Étoile", last_name="Gérée", agent_driver="internal")
        other = Agent(user_id=subjects["none"].id, code=f"fixture-skill-other-{signature}", title_id=title.id,
                      first_name="Observation", last_name="Voisine", agent_driver="internal")
        writer.add_all([owned, other])
        await writer.flush()
        writer.add_all([TeamUserModel(team_id=team.id, user_id=subjects["read"].id),
                        AgentTeam(team_id=team.id, agent_id=other.id)])
        live = SkillCategory(label=f"Synthetic current {signature}")
        old = SkillCategory(label=f"Synthetic retired {signature}", deleted_at=stamp)
        writer.add_all([live, old])
        await writer.flush()
        valid = Skill(code=key, label="Étoiles synthétiques", created_at=stamp, revision=3, category_id=live.id)
        invalid = Skill(code=bad_key, label="Plan sans instructions", category_id=live.id, enabled=False)
        absent = Skill(code=absent_key, label="Plan non monté", category_id=old.id)
        archived = Skill(code=archived_key, label="Ancien plan", category_id=live.id, deleted_at=stamp)
        private = Skill(code=key, label="Notice personnelle non publique", owner_agent_id=other.id)
        writer.add_all([valid, invalid, absent, archived, private])
        await writer.flush()
        ids = {row.code: row.id for row in (valid, invalid, absent, archived)}
        private_id, role_id, read_id, own_id = private.id, read_role.id, privileges["SKILL_ACCESS"].id, owned.id
        other_id, manage_id = other.id, privileges["AGENT_MANAGE_ALL"].id
        category_id, old_category_id = live.id, old.id
        emails = {access: subject.email for access, subject in subjects.items()}

    with (
        _package(key, {"SKILL.md": source, "notes/café.md": note, "data.bin": b"\0\xff",
                       "large.txt": b"x" * (2 * 1024 * 1024 + 1)}) as package,
        _package(bad_key, {"notes/readme": b"Missing SKILL.md"}),
    ):
        async with (
            _standalone(settings.POSTGRES_DB) as native,
            httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        ):
            async def login(email):
                native.cookies.clear()
                response = await native.post("/api/auth/login-json", json={"email": email, "password": credentials})
                assert response.status_code == 200, response.text
                return {"Authorization": f"Bearer {response.json()['access_token']}"}

            async def same(route, status=200, *, headers=None, params=None):
                rust = await native.get(route, headers=headers, params=params)
                python = await legacy.get(route, headers=headers, params=params)
                assert rust.status_code == python.status_code == status, (route, rust.text, python.text)
                assert rust.json() == python.json(), (route, rust.text, python.text)
                return rust.json()

            reader = await login(emails["read"])
            catalogue = await same(ROOT, headers=reader)
            assert (await native.get(ROOT)).status_code == 401
            rows = {item["id"]: item for item in catalogue}
            assert private_id not in rows and ids[archived_key] not in rows
            assert rows[ids[key]]["description"] == "Noter les étoiles et les trajectoires."
            assert rows[ids[key]]["file_count"] == 4 and rows[ids[key]]["created_at"] == "2026-09-10T00:00:00Z"
            assert rows[ids[bad_key]]["enabled"] is False and rows[ids[bad_key]]["valid"] is False
            assert rows[ids[absent_key]]["available"] is False and rows[ids[absent_key]]["category_label"] is None
            assert rows[ids[absent_key]]["category_id"] == old_category_id
            assert any(row["code"] == "galaris" and row["system"] and row["valid"] for row in catalogue)
            categories = {entry["id"]: entry for entry in await same(f"{ROOT}/categories", headers=reader)}
            assert categories[category_id]["skill_count"] == 2 and old_category_id not in categories
            managed = await same(f"{ROOT}/agents", headers=reader)
            assert [row["id"] for row in managed] == [own_id]
            assert await same(f"{ROOT}/{ids[key]}", headers=reader) == rows[ids[key]]
            for identity in (ids[archived_key], private_id, 0):
                await same(f"{ROOT}/{identity}", 404, headers=reader)
                await same(f"{ROOT}/{identity}/content", 404, headers=reader, params={"path": "SKILL.md"})
            files = await same(f"{ROOT}/{ids[key]}/files", headers=reader)
            assert [entry["path"] for entry in files] == ["SKILL.md", "data.bin", "large.txt", "notes/café.md"]
            entry = await same(f"{ROOT}/{ids[key]}/content", headers=reader, params={"path": "SKILL.md"})
            assert entry["size"] == len(source) and entry["content"] == source.decode().replace("\r\n", "\n")
            for path, status in (("notes/café.md", 200), ("no.md", 404), ("data.bin", 422),
                                 ("large.txt", 422), ("../SKILL.md", 422)):
                await same(f"{ROOT}/{ids[key]}/content", status, headers=reader, params={"path": path})

            for access in ("edit", "assign"):
                identity = await login(emails[access])
                assert await same(f"{ROOT}/agents", headers=identity) == []
                assert await same(f"{ROOT}/{ids[key]}", headers=identity) == rows[ids[key]]
            no_read = await login(emails["none"])
            denied = await same(ROOT, 403, headers=no_read)
            assert "SKILL_ACCESS" in str(denied)
            assert (await native.post(ROOT, headers=reader, json={})).status_code == 405
            assert (await native.get(f"{ROOT}/authorizations", headers=reader)).status_code == 404

            # A local link is never read, even with access to this public Skill.
            (package / "alias.md").symlink_to(package / "SKILL.md")
            await same(f"{ROOT}/{ids[key]}/files", 422, headers=reader)
            await same(f"{ROOT}/{ids[key]}/content", 422, headers=reader, params={"path": "alias.md"})
            assert (package / "SKILL.md").read_bytes() == source

            async with committed_database.begin() as writer:
                writer.add(RolePrivilege(role_id=role_id, privilege_id=manage_id))
            assert {own_id, other_id} <= {agent["id"] for agent in await same(f"{ROOT}/agents", headers=reader)}

            async with committed_database.begin() as writer:
                await writer.execute(delete(RolePrivilege).where(
                    RolePrivilege.role_id == role_id, RolePrivilege.privilege_id == read_id,
                ))
            for route in (ROOT, f"{ROOT}/categories", f"{ROOT}/agents", f"{ROOT}/{ids[key]}/files"):
                await same(route, 403, headers=reader)
