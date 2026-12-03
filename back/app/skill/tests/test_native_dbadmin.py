"""Qualify the compiled Skill seed and existing ownership boundaries on PostgreSQL."""

import json
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

import pytest
from sqlalchemy import delete, select, text, update

from app.agent import Agent, Title, list_driver_specs
from app.skill import dbadmin, storage
from app.skill.models import AgentSkill, Skill, SkillCategory
from app.skill.native_catalogue import render_bootstrap_catalogue
from core import settings
from core.dbadmin import DbAdminDatasetResult, DbAdminFatalError, DbAdminNativeDataset, DbAdminRegistry
from core.dbadmin._internal.dataset_merge import merge_native_dataset
from core.native_runtime import RuntimeFeature, runtime_binary
from core.params import Param, Params
from core.user import UserModel
from modules import load_dbadmin_contributions


_SYSTEM = "app.skill.system"
_INSTALLED = "app.skill.installed"
_CATEGORY = "app.skill.galaris_category"
_CATEGORY_ASSIGNMENTS = "app.skill.galaris_category_assignments"
_ASSIGNMENTS = "app.skill.assignments"


def _datasets() -> dict[str, DbAdminNativeDataset]:
    assert runtime_binary(RuntimeFeature.SKILL_BOOTSTRAP) is not None
    registry = DbAdminRegistry()
    load_dbadmin_contributions(registry)
    keys = [dataset.key for dataset in registry.datasets]
    old = dbadmin.datasets()
    assert [dataset.key for dataset in old] == [_SYSTEM, _INSTALLED, _CATEGORY, _CATEGORY_ASSIGNMENTS, _ASSIGNMENTS]
    assert keys.index("app.services.mandatory.connections") < keys.index(_SYSTEM)
    assert keys.index("core.params.declarations") < keys.index(_ASSIGNMENTS)
    assert keys.index(_SYSTEM) < keys.index(_INSTALLED) < keys.index(_CATEGORY) < keys.index(_CATEGORY_ASSIGNMENTS) < keys.index(_ASSIGNMENTS)
    selected: dict[str, DbAdminNativeDataset] = {}
    for previous in old:
        current = next(dataset for dataset in registry.datasets if dataset.key == previous.key)
        assert isinstance(current, DbAdminNativeDataset)
        assert current.required and current.depends_on == previous.depends_on
        selected[current.key] = current
    return selected


def test_native_skill_declarations_follow_activated_driver_and_bundle_sources() -> None:
    packaged = Path(__file__).resolve().parents[1] / "bootstrap_catalogue.json"
    assert packaged.read_text(encoding="utf-8") == render_bootstrap_catalogue()


@pytest.mark.asyncio
async def test_native_skill_bootstrap_reconciles_categories_and_inheritance_without_overwriting_revocations(
    committed_database, monkeypatch, tmp_path,
):
    monkeypatch.setattr(type(settings), "GALARIS_SKILLS_ROOT", str(tmp_path / "skills"))
    native = _datasets()
    plugin = storage.PLUGIN_DEVELOPMENT_SKILL_CODE
    async with committed_database.begin() as connection:
        await connection.execute(delete(Skill).where(Skill.owner_agent_id.is_(None)))
        await connection.execute(delete(SkillCategory).where(SkillCategory.label == dbadmin.INITIAL_CATEGORY_LABEL))
        default = SkillCategory(label="Administrator taxonomy")
        user = UserModel(email="native-skill-admin@example.test", hashed_password="synthetic-unused")
        title = Title(label="Native Skill test", gender="X")
        connection.add_all([default, user, title])
        await connection.flush()
        extension_code = "test_native_driver"
        registered = (*list_driver_specs(), SimpleNamespace(code=extension_code))
        monkeypatch.setattr(dbadmin, "list_driver_specs", lambda: registered)
        agents = [
            Agent(code=code, first_name="Synthetic", last_name=code, user_id=user.id, title_id=title.id,
                  agent_driver=driver)
            for code, driver in [
                ("native-assistant", "internal"),
                ("native-extension", extension_code),
                ("native-unknown", "unregistered_driver"),
                ("native-retired", "internal"),
            ]
        ]
        connection.add_all(agents)
        await connection.flush()
        assistant, extension, unknown, retired = (agent.id for agent in agents)
        agents[-1].soft_delete()
        await connection.execute(update(Param).where(Param.name == Params.GALARIS_AGENT_ID).values(value=str(assistant)))
        existing = Skill(code=plugin, label="Old system label", global_enabled=True, enabled=False, category_id=default.id)
        owned = Skill(code=plugin, label="Personal homonym", owner_agent_id=extension)
        hidden = Skill(code="administrator-removed", label="Archived", enabled=False)
        hidden.soft_delete()
        connection.add_all([existing, owned, hidden])
        await connection.flush()
        existing_id, own_id, hidden_id, custom_category = existing.id, owned.id, hidden.id, default.id
        # A previous administrator revocation is more authoritative than any
        # newly seeded default for the installation assistant.
        connection.add(AgentSkill(agent_id=assistant, skill_id=existing_id, active=False))

    assert native[_ASSIGNMENTS].protected_environment is not None
    assert (await merge_native_dataset(native[_SYSTEM])).inserted == len(storage.SYSTEM_SKILLS) - 1
    assert await merge_native_dataset(native[_INSTALLED]) == DbAdminDatasetResult()
    assert await merge_native_dataset(native[_CATEGORY]) == DbAdminDatasetResult(inserted=1)
    assert (await merge_native_dataset(native[_CATEGORY_ASSIGNMENTS])).updated == len(storage.SYSTEM_SKILLS) - 1
    assert (await merge_native_dataset(native[_ASSIGNMENTS])).inserted == 2 * len(storage.SYSTEM_SKILLS) - 1
    async with committed_database() as connection:
        now = await connection.get(Skill, existing_id)
        assert now is not None and now.category_id == custom_category
        assert now.system and now.global_enabled and not now.enabled
        assert now.label == next(skill.label for skill in storage.SYSTEM_SKILLS if skill.code == plugin)
        default_id = await connection.scalar(select(SkillCategory.id).where(SkillCategory.label == dbadmin.INITIAL_CATEGORY_LABEL))
        generics = (await connection.scalars(select(Skill).where(Skill.owner_agent_id.is_(None), Skill.system))).all()
        assert {skill.code for skill in generics} == {definition.code for definition in storage.SYSTEM_SKILLS}
        assert all(skill.category_id == default_id for skill in generics if skill.id != existing_id)
        assert (await connection.get(Skill, own_id)).category_id is None
        assignments = (await connection.execute(text(
            "SELECT agent_id, skill_id, active, xmin::text FROM public.agent_skills ORDER BY agent_id, skill_id",
        ))).all()
        assert {row.agent_id for row in assignments} == {assistant, extension}
        assert not {own_id, hidden_id} & {row.skill_id for row in assignments}
        assert all(row.active is (False if (row.agent_id, row.skill_id) == (assistant, existing_id) else None)
                   for row in assignments)
    # Only a missing plugin override is initialized. Renaming is not a
    # condition: the authoritative installation marker is the durable agent ID.
    async with committed_database.begin() as connection:
        await connection.execute(delete(AgentSkill).where(AgentSkill.agent_id == assistant, AgentSkill.skill_id == existing_id))
    assert await merge_native_dataset(native[_ASSIGNMENTS]) == DbAdminDatasetResult(inserted=1)
    async with committed_database() as connection:
        restored = (await connection.execute(text(
            "SELECT agent_id, skill_id, active, xmin::text FROM public.agent_skills ORDER BY agent_id, skill_id",
        ))).all()
        assert next(row for row in restored if (row.agent_id, row.skill_id) == (assistant, existing_id)).active
        assert [row for row in restored if (row.agent_id, row.skill_id) != (assistant, existing_id)] == [
            row for row in assignments if (row.agent_id, row.skill_id) != (assistant, existing_id)
        ]
        restored_sequence = await connection.scalar(text("SELECT last_value FROM public.agent_skills_id_seq"))
    for dataset in native.values():
        assert await merge_native_dataset(dataset) == DbAdminDatasetResult()
    async with committed_database() as connection:
        assert (await connection.execute(text(
            "SELECT agent_id, skill_id, active, xmin::text FROM public.agent_skills ORDER BY agent_id, skill_id",
        ))).all() == restored
        assert await connection.scalar(text("SELECT last_value FROM public.agent_skills_id_seq")) == restored_sequence


def _pending(root: Path, payload: str) -> Path:
    operation = root / ".staging" / "releases" / str(uuid4())
    operation.mkdir(parents=True)
    (operation / "state.json").write_text(payload, encoding="utf-8")
    return operation


@pytest.mark.asyncio
async def test_native_installed_skill_scan_respects_ownership_markers_and_does_not_read_package_bodies(
    committed_database, monkeypatch, tmp_path,
):
    root = tmp_path / "skills"
    monkeypatch.setattr(type(settings), "GALARIS_SKILLS_ROOT", str(root))
    for name in (".personal", ".trash", "galaris", "installed", "invalid spelling",
                 "pending-release", "pending-assignment", "legacy-release", "administrator-owned"):
        (root / name).mkdir(parents=True)
    (root / "inside").symlink_to(root / "installed", target_is_directory=True)
    (root / "native-file").write_text("synthetic bytes", encoding="utf-8")
    body = root / "installed" / "SKILL.md"
    body.write_bytes(b"synthetic unreadable as UTF-8: \xff")
    for marker in [
        {"code": "old-name", "target_code": "pending-release", "direction": "release"},
        {"code": "pending-assignment", "target_code": "private", "direction": "assign"},
        {"code": "older-name", "target_code": "legacy-release"},
    ]:
        _pending(root, json.dumps(marker))
    async with committed_database.begin() as connection:
        existing = Skill(code="administrator-owned", label="Keep this label", enabled=False, global_enabled=True)
        connection.add(existing)
        await connection.flush()
        existing_id = existing.id
    dataset = _datasets()[_INSTALLED]
    assert await merge_native_dataset(dataset) == DbAdminDatasetResult(inserted=1)
    assert await merge_native_dataset(dataset) == DbAdminDatasetResult()
    async with committed_database() as connection:
        listed = (await connection.scalars(select(Skill).where(Skill.system.is_(False)))).all()
        assert {(row.code, row.label, row.enabled, row.global_enabled) for row in listed} == {
            ("installed", "installed", True, False),
            ("administrator-owned", "Keep this label", False, True),
        }
        assert await connection.get(Skill, existing_id) is not None
    assert body.read_bytes() == b"synthetic unreadable as UTF-8: \xff"
    assert len(list((root / ".staging" / "releases").iterdir())) == 3


@pytest.mark.asyncio
@pytest.mark.parametrize("obstruction", ["reserved name", "bad marker", "symlink marker"])
async def test_native_install_scan_preserves_data_on_ambiguous_legacy_state(
    committed_database, monkeypatch, tmp_path, obstruction,
):
    root = tmp_path / "skills"
    (root / "ordinary").mkdir(parents=True)
    monkeypatch.setattr(type(settings), "GALARIS_SKILLS_ROOT", str(root))
    if obstruction == "reserved name":
        problem = root / "personnal"
        problem.mkdir()
        expected = "reserved URI branch"
    else:
        directory = _pending(root, "bad marker")
        problem = directory / "state.json"
        if obstruction == "symlink marker":
            origin = tmp_path / "separate-marker"
            origin.write_text('{"target_code":"ordinary"}', encoding="utf-8")
            problem.unlink()
            problem.symlink_to(origin)
        expected = "pending Skill ownership marker"
    with pytest.raises(DbAdminFatalError, match=expected):
        await merge_native_dataset(_datasets()[_INSTALLED])
    assert problem.exists()
    async with committed_database() as connection:
        assert await connection.scalar(select(Skill.id).where(Skill.code == "ordinary")) is None
