"""The native personal Skill browser matches FastAPI without widening Agent scope."""

import asyncio
from contextlib import contextmanager, asynccontextmanager
from datetime import datetime, timezone
from pathlib import Path
import shutil
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select, text

from app.agent.models import Agent, AgentTeam, Title
from app.skill.models import AgentSkill, Skill, SkillLearningEvidence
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
def _package(code, files, *, owner=None):
    root = Path(settings.GALARIS_SKILLS_ROOT)
    assert root == Path("/data/skills") and settings.POSTGRES_DB.startswith("test_concurrency_")
    if owner is not None:
        root = root / ".personal" / str(owner)
    package = root / code
    package.mkdir(parents=True)
    try:
        for path, body in files.items():
            target = package / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(body)
        yield package
    finally:
        shutil.rmtree(package)


@asynccontextmanager
async def _clients(database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", database)
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(email, password):
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert signed.status_code == 200, signed.text
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        async def same(route, status=200, *, headers=None, params=None):
            rust = await native.get(route, headers=headers, params=params)
            python = await legacy.get(route, headers=headers, params=params)
            assert rust.status_code == python.status_code == status, (route, rust.text, python.text)
            assert rust.json() == python.json(), (route, rust.text, python.text)
            return rust.json()

        yield native, login, same


@pytest.mark.asyncio
async def test_skill_validation_does_not_echo_submitted_path_query_or_context(committed_database, monkeypatch):
    username, password = "skill-validator@example.com", "Synthetic validation test password v2"
    async with committed_database.begin() as writer:
        privilege = await writer.scalar(select(Privilege).where(Privilege.code == "SKILL_ACCESS"))
        user = User(email=username, hashed_password=encrypt_password(password), is_active=True)
        role = Role(code="synthetic-skill-validation", privileges=[privilege])
        writer.add_all([user, role])
        await writer.flush()
        writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
    async with _clients(committed_database, monkeypatch) as (_, login, same):
        headers = await login(username, password)
        marker = "synthetic-secret-not-echoed"
        for route in (f"{ROOT}/{marker}", f"{ROOT}/{marker}/files",
                      f"{ROOT}/1/content", f"{ROOT}/{marker}/content"):
            error = await same(route, 422, headers=headers)
            assert marker not in str(error)
            assert all(set(field) == {"type", "loc", "msg"} for field in error["detail"])
        reflected_word = await same(f"{ROOT}/Input", 422, headers=headers)
        assert reflected_word["detail"][0]["msg"].startswith("<redacted>")
        error = await same(f"{ROOT}/personal", 422, headers=headers,
                           params={"owner_agent_id": 0, "page": "synthetic-secret", "page_size": 501, "search": "x" * 256})
        assert all(set(field) == {"type", "loc", "msg"} for field in error["detail"])
        assert any(issue["msg"].endswith("<redacted>") for issue in error["detail"])


@pytest.mark.asyncio
async def test_native_personal_skills_keep_scope_evidence_and_revision_across_refresh(committed_database, monkeypatch):
    marker = uuid4().hex[:8]
    username, other_email, no_agent = (f"{role}-{marker}@example.com" for role in ("owner", "peer", "none"))
    password = "Synthetic private Skill at the valley 52"
    code = f"synthetic-valley-{marker}"
    archived_code = f"synthetic-retired-{marker}"
    stamp = datetime(2026, 8, 1, tzinfo=timezone.utc)
    content = (f"---\r\nname: {code}\r\ndescription: Une instruction synthétique.\r\n---\r\n"
               "\r\n# Compétence privée et récente\r\n").encode()
    async with committed_database.begin() as writer:
        privileges = {item.code: item for item in (await writer.scalars(select(Privilege).where(
            Privilege.code.in_(["SKILL_ACCESS", "AGENT_MANAGE_ALL"]),
        ))).all()}
        read_role = Role(code=f"fixture-personal-{marker}", privileges=[privileges["SKILL_ACCESS"]])
        other_role = Role(code=f"fixture-personal-unselected-{marker}", privileges=[privileges["AGENT_MANAGE_ALL"]])
        writer.add_all([read_role, other_role])
        people = [User(email=email, hashed_password=encrypt_password(password), is_active=True, language="fr")
                  for email in (username, other_email, no_agent)]
        title = Title(label="Synthetic Personal Skill title", gender="X")
        team = TeamModel(name="Synthetic Personal Skill dialogue team")
        writer.add_all([title, team, *people])
        await writer.flush()
        for human in people:
            writer.add(Assignment(user_id=human.id, role_id=read_role.id, is_default=True))
        writer.add(Assignment(user_id=people[0].id, role_id=other_role.id))
        owners = [
            Agent(user_id=human.id, code=f"fixture-private-{suffix}-{marker}", title_id=title.id,
                  first_name="Étoile", last_name=suffix, agent_driver="internal", deleted_at=deleted)
            for human, suffix, deleted in ((people[0], "Source", None), (people[1], "Voisine", None),
                                            (people[0], "Historisée", stamp))
        ]
        writer.add_all(owners)
        await writer.flush()
        own, other, retired_agent = [owner.id for owner in owners]
        writer.add_all([TeamUserModel(team_id=team.id, user_id=people[0].id),
                        AgentTeam(team_id=team.id, agent_id=other)])

        private = Skill(code=code, label="A - Vallée", owner_agent_id=own, revision=3, enabled=False,
                        created_at=stamp, learning_key=uuid4(), learning_evidence_count=3, learning_score=.8)
        extra = Skill(code="fixture-alternate", label="B - Altitude", owner_agent_id=own, created_at=stamp)
        archived = Skill(code=archived_code, label="C - Archived", owner_agent_id=own, deleted_at=stamp)
        peer = Skill(code=code, label="Peer package", owner_agent_id=other)
        retired = Skill(code=code, label="Retired agent's file", owner_agent_id=retired_agent)
        generic = Skill(code=code, label="Public package sharing the code")
        writer.add_all([private, extra, archived, peer, retired, generic])
        await writer.flush()
        ids = {tag: item.id for tag, item in zip(
            ("private", "extra", "archived", "peer", "retired", "generic"),
            (private, extra, archived, peer, retired, generic), strict=True,
        )}
        role_id = read_role.id
        read_id = privileges["SKILL_ACCESS"].id
        write_id = privileges["AGENT_MANAGE_ALL"].id
        writer.add_all([AgentSkill(agent_id=own, skill_id=private.id, active=True),
                        AgentSkill(agent_id=other, skill_id=extra.id, active=True)])
        writer.add(SkillLearningEvidence(skill_id=private.id, source_ref="document://synthetic-learning",
            source_fingerprint="a" * 64, instruction_digest="b" * 64, operation="REINFORCE",
            polarity="positive", weight=.9, confidence=.75, evidence_refs=["document://synthetic-allowed"],
            rationale="Synthetic authorized learning evidence.", created_at=stamp))

    with (
        _package(code, {"SKILL.md": content, "notes/café.md": b"Personal appendix"}, owner=own) as package,
        _package(code, {"SKILL.md": b"Generic fallback not authorized in personal browser"}),
        _package(code, {"SKILL.md": b"Other Agent private marker"}, owner=other),
        _package(code, {"SKILL.md": b"Retired Agent private marker"}, owner=retired_agent),
        _package(archived_code, {"SKILL.md": b"Archived Skill private marker"}, owner=own),
    ):
        async with _clients(committed_database, monkeypatch) as (native, login, same):
            headers = await login(username, password)
            index = f"{ROOT}/personal"
            detail = f"{index}/{ids['private']}"
            preview = f"{detail}/content"
            listing = await same(index, headers=headers)
            assert listing["total"] == 2 and [row["id"] for row in listing["items"]] == [ids["private"], ids["extra"]]
            assert listing["items"][0]["enabled"] and not listing["items"][1]["enabled"]
            assert listing["items"][0]["learning"]["qualified"]
            assert await same(index, headers=headers, params={"owner_agent_id": other}) == {"items": [], "total": 0}
            await same(index, 404, headers=headers, params={"owner_agent_id": retired_agent})
            page = await same(index, headers=headers, params={"page_size": 1, "page": 2})
            assert page["total"] == 2 and page["items"][0]["id"] == ids["extra"]
            assert (await same(index, headers=headers, params={"search": "  VALLÉE  "}))["total"] == 1
            opened = await same(detail, headers=headers)
            [proof] = opened["learning_evidences"]
            assert proof["evidence_refs"] == ["document://synthetic-allowed"]
            assert {"source_fingerprint", "instruction_digest"}.isdisjoint(proof)
            assert [file["path"] for file in opened["files"]] == ["SKILL.md", "notes/café.md"]
            rendered = await same(preview, headers=headers)
            assert rendered["revision"] == 3 and rendered["size"] == len(rendered["content"].encode())
            assert rendered["content"] == content.decode().replace("\r\n", "\n")
            for hidden in ("archived", "peer", "retired", "generic"):
                await same(f"{index}/{ids[hidden]}", 404, headers=headers)
                await same(f"{index}/{ids[hidden]}/content", 404, headers=headers)
            await same(f"{ROOT}/{ids['private']}", 404, headers=headers)
            no_owner = await login(no_agent, password)
            assert await same(index, headers=no_owner) == {"items": [], "total": 0}
            assert (await native.put(preview, headers=headers, json={})).status_code == 405

            async def waiting_for_preview_lock():
                async with asyncio.timeout(4):
                    while True:
                        async with committed_database() as observer:
                            waiting = await observer.scalar(text("""
                                SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database()
                                    AND wait_event_type='Lock' AND query LIKE '%FOR UPDATE OF skill%')
                            """))
                        if waiting:
                            return
                        await asyncio.sleep(.025)

            updated = content.replace("récente".encode(), "corrigée".encode())
            async with committed_database.begin() as editor:
                await editor.execute(text("SELECT id FROM skills WHERE id=:id FOR UPDATE"), {"id": ids["private"]})
                read = asyncio.create_task(native.get(preview, headers=headers))
                try:
                    await waiting_for_preview_lock()
                    (package / "SKILL.md").write_bytes(updated)
                    await editor.execute(text("UPDATE skills SET revision=revision+1 WHERE id=:id"), {"id": ids["private"]})
                except BaseException:
                    read.cancel()
                    await asyncio.gather(read, return_exceptions=True)
                    raise
            observed = await read
            assert observed.status_code == 200 and observed.json()["revision"] == 4
            assert observed.json()["content"] == updated.decode().replace("\r\n", "\n")

            async with committed_database.begin() as writer:
                writer.add(RolePrivilege(role_id=role_id, privilege_id=write_id))
                await writer.execute(text("UPDATE params SET value='0.85' WHERE name='SKILL_LEARNING_ACTIVATION_SCORE'"))
            # The Rust reader uses the committed runtime policy on a fresh page.
            threshold = await native.get(detail, headers=headers)
            assert threshold.status_code == 200 and threshold.json()["skill"]["learning"]["qualified"] is False
            assert (await same(f"{index}/{ids['peer']}", headers=headers))["skill"]["owner_agent_id"] == other
            await same(f"{index}/{ids['retired']}", 404, headers=headers)
            async with committed_database.begin() as writer:
                await writer.execute(text("SELECT id FROM skills WHERE id=:id FOR UPDATE"), {"id": ids["private"]})
                pending = asyncio.create_task(native.get(preview, headers=headers))
                try:
                    await waiting_for_preview_lock()
                    await writer.execute(delete(RolePrivilege).where(
                        RolePrivilege.role_id == role_id, RolePrivilege.privilege_id == read_id,
                    ))
                except BaseException:
                    pending.cancel()
                    await asyncio.gather(pending, return_exceptions=True)
                    raise
            denied = await pending
            assert denied.status_code == 403 and "corrigée" not in denied.text
            await same(index, 403, headers=headers)
