"""Exercise native DbAdmin recovery with real staged paths and PostgreSQL receipts."""

from pathlib import Path
from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.agent import Agent, Title
from app.skill import interface, storage
from app.skill.models import AgentSkill, Skill, SkillOwnershipRelease
from core import settings
from core.database import get_db_session
from core.dbadmin import DbAdminRegistry
from core.dbadmin.actions import run_dataset, run_reconciler
from core.dbadmin.datasource import DbAdminNativeReconciler
from core.user import UserModel
from modules import load_dbadmin_contributions


_CODE = "synthetic-ownership-guide"
_TARGET = "synthetic-ownership-target"
_CONTENT = b"---\nname: synthetic-ownership-guide\ndescription: Synthetic recovery fixture.\n---\n\nNever executed.\n"
_ASSET = bytes((0x00, 0xD5, 0xFF, 0x01))


def _recovery(root: Path) -> DbAdminNativeReconciler:
    registry = DbAdminRegistry()
    load_dbadmin_contributions(registry)
    (recovery,) = (item for item in registry.reconcilers if item.key == "app.skill.ownership_recovery")
    assert isinstance(recovery, DbAdminNativeReconciler)
    assert recovery.required and recovery.depends_on == ("app.skill.assignments",)
    assert recovery.protected_environment is not None
    assert recovery.protected_environment() == {"GALARIS_DBADMIN_SKILLS_ROOT": str(root)}
    return recovery


async def _fixture(factory, root: Path, *, direction: str):
    async with factory.begin() as connection:
        user = UserModel(email="native-skill-recovery@example.test", hashed_password="unused")
        title = Title(label="Synthetic recovery", gender="X")
        connection.add_all([user, title])
        await connection.flush()
        owner = Agent(code="skill-recovery-owner", user_id=user.id, title_id=title.id,
                      first_name="Synthetic", last_name="Owner")
        second = Agent(code="skill-recovery-recipient", user_id=user.id, title_id=title.id,
                       first_name="Synthetic", last_name="Recipient")
        connection.add_all([owner, second])
        await connection.flush()
        owner_id = None if direction == "assign" else owner.id
        skill = Skill(code=_CODE, label="Synthetic recovery", owner_agent_id=owner_id)
        connection.add(skill)
        await connection.flush()
        # Even a disabled override must survive rollbacks and retries unchanged.
        connection.add(AgentSkill(agent_id=owner.id, skill_id=skill.id, active=False))
        result = (user.id, owner.id, second.id, skill.id)
    source = storage.skill_dir(_CODE, owner_agent_id=owner_id)
    source.mkdir(parents=True)
    (source / "SKILL.md").write_bytes(_CONTENT)
    # Component order, and not a flat filename sort, is the legacy checksum rule.
    (source / "a").mkdir()
    (source / "a" / "asset.bin").write_bytes(_ASSET)
    (source / "a-asset.bin").write_bytes(_ASSET[::-1])
    assert source.is_relative_to(root)
    return result, source


async def _state(factory, skill_id):
    async with factory() as connection:
        return (await connection.execute(text(
            """SELECT s.owner_agent_id, s.code, s.revision, s.xmin::text, a.agent_id, a.active, a.xmin::text
               FROM public.skills s LEFT JOIN public.agent_skills a ON a.skill_id = s.id
               WHERE s.id = :skill ORDER BY a.agent_id""",
        ), {"skill": skill_id})).all()


@pytest.mark.asyncio
@pytest.mark.parametrize(("direction", "crash"), [
    ("release", "published"), ("assign", "published"), ("transfer", "quarantined"), ("release", "restored"),
])
async def test_native_rollback_restores_exact_original_and_preserves_grants(
    committed_database, monkeypatch, tmp_path, direction, crash,
):
    root = tmp_path / "skills"
    monkeypatch.setattr(type(settings), "GALARIS_SKILLS_ROOT", str(root))
    (_, owner, recipient, skill), source = await _fixture(committed_database, root, direction=direction)
    initial = await _state(committed_database, skill)
    operation = uuid4()
    operation_dir = root / ".staging" / "releases" / str(operation)
    if direction == "release":
        storage.prepare_ownership_release(str(operation), skill, owner, _CODE, _TARGET)
        target = storage.skill_dir(_TARGET)
    else:
        storage.prepare_ownership_release(str(operation), skill, recipient, _CODE, _TARGET,
                                          direction="assign", source_owner=owner if direction == "transfer" else None)
        target = storage.skill_dir(_TARGET, owner_agent_id=recipient)
    assert target.is_dir() and not source.exists()
    assert (operation_dir / "original" / "SKILL.md").read_bytes() == _CONTENT
    if crash in {"quarantined", "restored"}:
        target.rename(operation_dir / "rollback-target")
    if crash == "restored":
        (operation_dir / "original").rename(source)

    reconciler = _recovery(root)
    assert await run_reconciler(reconciler) is None
    assert await run_reconciler(reconciler) is None
    assert await _state(committed_database, skill) == initial
    assert not target.exists() and not operation_dir.exists()
    assert not list((root / ".staging" / "ownership-cleanup").iterdir())
    assert (source / "SKILL.md").read_bytes() == _CONTENT
    assert (source / "a" / "asset.bin").read_bytes() == _ASSET
    assert (source / "a-asset.bin").read_bytes() == _ASSET[::-1]
    async with committed_database() as connection:
        assert await connection.get(SkillOwnershipRelease, operation) is None


@pytest.mark.asyncio
@pytest.mark.parametrize("archived", [False, True])
async def test_native_cleanup_respects_committed_receipt_and_keeps_current_target_bytes(
    committed_database, monkeypatch, tmp_path, archived,
):
    import shutil

    root = tmp_path / "skills"
    monkeypatch.setattr(type(settings), "GALARIS_SKILLS_ROOT", str(root))
    (user, _, _, skill), source = await _fixture(committed_database, root, direction="release")
    operation = uuid4()
    operation_dir = root / ".staging" / "releases" / str(operation)
    recover = storage.recover_ownership_release

    def leave_pending(raw, *, committed, deleted=False):
        if committed:
            raise OSError("Synthetic process stopped after durable receipt")
        recover(raw, committed=committed, deleted=deleted)

    with monkeypatch.context() as injection:
        injection.setattr(storage, "recover_ownership_release", leave_pending)
        async with get_db_session():
            result = await interface.release_ownership(skill, actor_user_id=user, expected_revision=1,
                                                       operation_id=operation, new_code=_TARGET)
    assert result["cleanup_pending"] is True and not source.exists()
    target = storage.skill_dir(_TARGET)
    changed = b"New administrator content after commit"
    if archived:
        async with committed_database.begin() as connection:
            (await connection.get(Skill, skill)).soft_delete()
        shutil.rmtree(target)
    else:
        (target / "a-asset.bin").write_bytes(changed)
    initial = await _state(committed_database, skill)
    reconciler = _recovery(root)
    assert await run_reconciler(reconciler) is None
    assert await run_reconciler(reconciler) is None
    assert not operation_dir.exists() and not source.exists()
    assert await _state(committed_database, skill) == initial
    if not archived:
        assert (target / "a-asset.bin").read_bytes() == changed
    async with committed_database() as connection:
        receipt = await connection.get(SkillOwnershipRelease, operation)
        assert receipt is not None and receipt.target_code == _TARGET


@pytest.mark.asyncio
@pytest.mark.parametrize("conflict", ["changed target", "conflicting source", "missing marker"])
async def test_native_ownership_conflicts_are_fatal_and_preserve_every_version(
    committed_database, monkeypatch, tmp_path, conflict,
):
    root = tmp_path / "skills"
    monkeypatch.setattr(type(settings), "GALARIS_SKILLS_ROOT", str(root))
    (_, owner, _, skill), source = await _fixture(committed_database, root, direction="release")
    operation = uuid4()
    staged = root / ".staging" / "releases" / str(operation)
    storage.prepare_ownership_release(str(operation), skill, owner, _CODE, _TARGET)
    target = storage.skill_dir(_TARGET)
    if conflict == "changed target":
        (target / "a-asset.bin").write_bytes(b"Concurrent synthetic modification")
        match = "changed destination"
    elif conflict == "conflicting source":
        source.mkdir()
        (source / "SKILL.md").write_bytes(b"Conflict must be preserved")
        match = "conflicting source"
    else:
        (staged / "state.json").unlink()
        match = "without their state marker"
        registry = DbAdminRegistry()
        load_dbadmin_contributions(registry)
        (installed,) = (dataset for dataset in registry.datasets if dataset.key == "app.skill.installed")
        scan_issue = await run_dataset(installed)
        assert scan_issue is not None and scan_issue.fatal and match in scan_issue.message
        async with committed_database() as connection:
            assert await connection.scalar(select(Skill.id).where(Skill.code == _TARGET)) is None
    original_target = (target / "SKILL.md").read_bytes()
    target_asset = (target / "a-asset.bin").read_bytes()
    initial = await _state(committed_database, skill)
    issue = await run_reconciler(_recovery(root))
    assert issue is not None and issue.fatal and match in issue.message
    assert await _state(committed_database, skill) == initial
    assert (target / "SKILL.md").read_bytes() == original_target
    assert (target / "a-asset.bin").read_bytes() == target_asset
    assert (staged / "original" / "SKILL.md").read_bytes() == _CONTENT
    if conflict == "conflicting source":
        assert (source / "SKILL.md").read_bytes() == b"Conflict must be preserved"
