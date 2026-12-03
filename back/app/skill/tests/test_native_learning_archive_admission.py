"""Verify archived Skill identity and publication admission with real PostgreSQL and Atlas."""

from dataclasses import dataclass
import hashlib
from pathlib import Path
from uuid import UUID, uuid4

import pytest
import pytest_asyncio
from sqlalchemy import select, text

from app.skill import learning_upgrade, storage
from app.skill.models import AgentSkill, Skill, SkillLearningEvidence
from core.dbadmin import DbAdminActionStatus, DbAdminMode, DbAdminPhase, DbAdminVerdict, SchemaTransitionSet, orchestrator
from core.dbadmin.actions import run_actions

from .test_learning_upgrade import compiled_learning_registry, legacy_tables
from .test_personal_packages import committed_skill_agents, personal


@dataclass(frozen=True)
class Archive:
    source_id: UUID
    evidence_id: UUID
    owner: int
    other_owner: int
    homonym_id: int
    code: str
    chosen: str
    path: Path
    published: bytes
    homonym: Path
    homonym_bytes: bytes


@pytest_asyncio.fixture
async def archive(dbadmin_db, committed_skill_agents, monkeypatch):
    db = dbadmin_db
    owner, other, _ = committed_skill_agents
    code = "learned-archival-admission"
    identity, evidence = uuid4(), uuid4()
    chosen = f"{code}-{identity.hex}"
    markdown = (
        f"---\nname: {code}\ndescription: Synthetic historical instructions.\n"
        "flags: !!set {alpha: null, beta: null, gamma: null, delta: null}\n"
        "metadata: {source: Synthetic}\n---\n\nOriginal body.\n"
    )
    await legacy_tables(db)
    homonym = Skill(code=code, label="Existing administrator Skill", owner_agent_id=owner.id,
                    creator_agent_id=owner.id)
    db.add(homonym)
    await db.flush()
    await db.execute(text("""INSERT INTO learned_skills(id,agent_id,code,label,markdown,suspended)
        VALUES (:source,:owner,:code,'Synthetic historical Skill',:markdown,true)"""),
        {"source": identity, "owner": owner.id, "code": code, "markdown": markdown})
    await db.execute(text("""INSERT INTO learned_skill_evidences
        (id,learned_skill_id,source_ref,source_fingerprint,operation,polarity,
         weight,confidence,evidence_refs,rationale,instruction_digest)
        VALUES (:id,:source,'galaris://task/synthetic','archive-admission','CREATE','positive',
                1.5,0.875,'["synthetic-tool"]','Synthetic evidence',:digest)"""),
        {"id": evidence, "source": identity, "digest": hashlib.sha256(markdown.encode()).hexdigest()})
    await db.commit()
    existing = storage.skill_dir(code, owner_agent_id=owner.id) / "SKILL.md"
    existing.parent.mkdir(parents=True)
    original = personal(code, "An unrelated administrator package.").markdown.encode()
    existing.write_bytes(original)
    # This is the actual SafeDumper order for this member set under
    # PYTHONHASHSEED=1, not the lexicographic native ordering.
    rendered = learning_upgrade._renamed_markdown(markdown, chosen)
    before, _, suffix = rendered.partition("flags: !!set\n")
    _, marker, after = suffix.partition("metadata:\n")
    assert marker
    legacy = (before + "flags: !!set\n  beta: null\n  delta: null\n  gamma: null\n  alpha: null\n"
              + marker + after).encode()
    target = storage.skill_dir(chosen, owner_agent_id=owner.id) / "SKILL.md"
    target.parent.mkdir()
    target.write_bytes(legacy)

    def forbid_python(*_args, **_kwargs):
        raise AssertionError("This test must exercise the compiled action, not compatibility")

    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _registry: None)
    monkeypatch.setattr(learning_upgrade, "transfer_personal_learning", forbid_python)
    monkeypatch.setattr(learning_upgrade, "run_postgres_command", forbid_python)
    return Archive(identity, evidence, owner.id, other.id, homonym.id, code, chosen, target, legacy, existing, original)


async def synchronize(registry):
    result = await orchestrator.synchronize_database(mode=DbAdminMode.TEST, target_registry=registry)
    (receipt,) = result.action_results
    assert receipt.key == "app.skill.personal_learning"
    return result, receipt


async def sources_survive(db, archive):
    assert await db.scalar(text("SELECT count(*) FROM learned_skills WHERE id = :id"),
                           {"id": archive.source_id}) == 1
    assert await db.scalar(text("SELECT count(*) FROM learned_skill_evidences WHERE id = :id"),
                           {"id": archive.evidence_id}) == 1
    assert archive.homonym.read_bytes() == archive.homonym_bytes


@pytest.mark.asyncio
async def test_native_learning_resumes_a_set_permutation_but_refuses_a_different_member(dbadmin_db, archive):
    registry = compiled_learning_registry()
    differing = archive.published.replace(b"  delta: null", b"  theta: null")
    archive.path.write_bytes(differing)
    inode = archive.path.stat().st_ino
    rejected, receipt = await synchronize(registry)
    assert rejected.verdict != DbAdminVerdict.CONVERGED
    assert receipt.status == DbAdminActionStatus.FAILED
    assert "Conflicting personal skill files" in receipt.message
    await sources_survive(dbadmin_db, archive)
    assert await dbadmin_db.scalar(select(Skill.id).where(Skill.learning_key == archive.source_id)) is None
    await dbadmin_db.commit()
    assert archive.path.read_bytes() == differing and archive.path.stat().st_ino == inode

    archive.path.write_bytes(archive.published)
    resumed, receipt = await synchronize(registry)
    assert resumed.verdict == DbAdminVerdict.CONVERGED, resumed.issues
    assert receipt.status == DbAdminActionStatus.APPLIED
    assert await dbadmin_db.scalar(text("SELECT to_regclass('public.learned_skills')")) is None
    assert await dbadmin_db.scalar(text("SELECT to_regclass('public.learned_skill_evidences')")) is None
    result = await dbadmin_db.scalar(select(Skill).where(Skill.learning_key == archive.source_id))
    assert result is not None and (result.owner_agent_id, result.code) == (archive.owner, archive.chosen)
    copied = await dbadmin_db.get(SkillLearningEvidence, archive.evidence_id)
    assert copied is not None and copied.skill_id == result.id
    assert archive.path.read_bytes() == archive.published and archive.path.stat().st_ino == inode
    assert archive.homonym.read_bytes() == archive.homonym_bytes


@pytest.mark.asyncio
async def test_native_learning_rejects_the_source_uuid_claimed_by_another_owner(dbadmin_db, archive):
    db = dbadmin_db
    other = await db.scalar(text("""INSERT INTO skills
        (owner_agent_id,creator_agent_id,code,label,revision,learning_key,learning_origin_code,
        learning_positive_weight,learning_negative_weight,learning_evidence_count,learning_score,
        learning_last_evidence_at,created_at,created_by,updated_at,updated_by,deleted_at,deleted_by)
        SELECT :foreign,:foreign,:chosen,label,revision,id,code,positive_weight,negative_weight,
        evidence_count,score,last_evidence_at,created_at,created_by,updated_at,updated_by,deleted_at,deleted_by
        FROM learned_skills WHERE id = :source RETURNING id"""),
        {"foreign": archive.other_owner, "chosen": archive.chosen, "source": archive.source_id})
    # Keep the rest of the migration's relational proof identical, including
    # suspension, so only the ownership/creator binding is contradictory.
    db.add(AgentSkill(skill_id=other, agent_id=archive.owner, active=False))
    await db.commit()
    foreign_path = storage.skill_dir(archive.chosen, owner_agent_id=archive.other_owner) / "SKILL.md"
    foreign_path.parent.mkdir(parents=True)
    foreign_path.write_bytes(archive.published)
    inodes = (archive.path.stat().st_ino, foreign_path.stat().st_ino)

    result, receipt = await synchronize(compiled_learning_registry())
    assert result.verdict != DbAdminVerdict.CONVERGED
    assert receipt.status == DbAdminActionStatus.FAILED
    await sources_survive(db, archive)
    row = await db.get(Skill, other)
    assert row is not None and row.owner_agent_id == row.creator_agent_id == archive.other_owner
    assert row.learning_key == archive.source_id
    assert await db.get(SkillLearningEvidence, archive.evidence_id) is None
    assert (archive.path.read_bytes(), foreign_path.read_bytes()) == (archive.published,) * 2
    assert (archive.path.stat().st_ino, foreign_path.stat().st_ino) == inodes


@pytest.mark.asyncio
async def test_native_learning_rolls_back_if_evidence_uuid_belongs_to_a_different_skill(dbadmin_db, archive):
    db = dbadmin_db
    archive.path.unlink()
    archive.path.parent.rmdir()
    await db.execute(text("""INSERT INTO skill_learning_evidences
        (id,skill_id,source_ref,source_fingerprint,operation,polarity,weight,confidence,
         evidence_refs,rationale,instruction_digest,created_at)
        SELECT id,:other,source_ref,source_fingerprint,operation,polarity,weight,confidence,
               evidence_refs,rationale,instruction_digest,created_at
        FROM learned_skill_evidences WHERE id = :id"""),
        {"other": archive.homonym_id, "id": archive.evidence_id})
    await db.commit()
    result, receipt = await synchronize(compiled_learning_registry())
    assert result.verdict != DbAdminVerdict.CONVERGED
    await sources_survive(db, archive)
    reused = await db.get(SkillLearningEvidence, archive.evidence_id)
    assert reused is not None and reused.skill_id == archive.homonym_id
    partial = await db.scalar(select(Skill.id).where(Skill.learning_key == archive.source_id))
    state = (partial, archive.path.exists())
    assert state == (None, False), (receipt.status, receipt.message, state)
    assert receipt.status == DbAdminActionStatus.FAILED
    assert "Conflicting personal Skill evidence identity" in receipt.message


@pytest.mark.asyncio
async def test_native_learning_does_not_accept_other_edits_by_redumping_a_set_archive(dbadmin_db, archive):
    db = dbadmin_db
    changed = archive.published.replace(b"  delta: null", b"  delta: operator keeps this note")
    archive.path.write_bytes(changed)
    inode = archive.path.stat().st_ino
    first_id, first_code = UUID(int=1), "learned-archival-prior"
    await db.execute(text("""INSERT INTO learned_skills(id,agent_id,code,label,markdown)
        VALUES (:id,:owner,:code,'First synthetic archive',:markdown)"""),
        {"id": first_id, "owner": archive.owner, "code": first_code, "markdown": personal(first_code).markdown})
    await db.commit()
    first_path = storage.skill_dir(first_code, owner_agent_id=archive.owner) / "SKILL.md"
    assert not first_path.exists()
    result, receipt = await synchronize(compiled_learning_registry())
    # PyYAML discards values stored under !!set keys. Such an edit cannot be
    # produced by SafeDumper, and must not qualify as a member permutation.
    assert result.verdict != DbAdminVerdict.CONVERGED, (receipt.status, receipt.message)
    await sources_survive(db, archive)
    assert receipt.status == DbAdminActionStatus.FAILED
    assert not first_path.exists()
    assert await db.scalar(select(Skill.id).where(Skill.learning_key.in_((first_id, archive.source_id)))) is None
    assert archive.path.read_bytes() == changed and archive.path.stat().st_ino == inode


@pytest.mark.asyncio
async def test_native_learning_rolls_back_sql_if_evidence_written_after_preflight_fails_proof(dbadmin_db, archive):
    db = dbadmin_db
    inode = archive.path.stat().st_ino
    # Inject drift after the read-only admission. The public trigger is
    # deliberately restricted to this direct native action test because the
    # production Atlas preflight rejects unmanaged public triggers.
    await db.execute(text("""CREATE FUNCTION public.mutate_synthetic_archive_proof() RETURNS trigger LANGUAGE plpgsql
        AS $$ BEGIN NEW.weight := NEW.weight + 1; RETURN NEW; END; $$"""))
    await db.execute(text("""CREATE TRIGGER mutate_synthetic_archive_proof
        BEFORE INSERT ON skill_learning_evidences FOR EACH ROW
        EXECUTE FUNCTION public.mutate_synthetic_archive_proof()"""))
    await db.commit()
    actions, issues = await run_actions(compiled_learning_registry(), DbAdminPhase.AFTER_EXPAND,
                                       SchemaTransitionSet(removed_tables=frozenset({"learned_skills"})))
    (receipt,) = actions
    assert receipt.status == DbAdminActionStatus.FAILED, (receipt, issues)
    assert "postcondition failed" in receipt.message
    await sources_survive(db, archive)
    assert await db.scalar(select(Skill.id).where(Skill.learning_key == archive.source_id)) is None
    assert await db.get(SkillLearningEvidence, archive.evidence_id) is None
    assert archive.path.read_bytes() == archive.published and archive.path.stat().st_ino == inode
