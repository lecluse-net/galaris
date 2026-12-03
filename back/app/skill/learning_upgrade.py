"""Transfer legacy DB-owned procedures to canonical personal packages before contraction."""

from __future__ import annotations

from datetime import datetime
from hashlib import sha256
import json
from uuid import UUID, uuid4

from pydantic import BaseModel, ConfigDict
from sqlalchemy import MetaData, Table, case, func, select, text
from sqlalchemy.engine import Connection
from sqlalchemy.ext.asyncio import AsyncSession

from core import settings
from core.database import run_postgres_command
from core.dbadmin import SchemaTransitionSet
from core.native_runtime import RuntimeFeature, capture_native_command, runtime_binary

from . import storage
from .contracts import SKILL_CATALOGUE_LOCK
from .models import AgentSkill, Skill, SkillLearningEvidence


class _LegacySkill(BaseModel):
    id: UUID
    agent_id: int
    code: str
    label: str
    markdown: str
    revision: int
    positive_weight: float
    negative_weight: float
    evidence_count: int
    score: float
    suspended: bool
    last_evidence_at: datetime | None
    created_at: datetime
    created_by: int | None = None
    updated_at: datetime | None = None
    updated_by: int | None = None
    deleted_at: datetime | None = None
    deleted_by: int | None = None


def needs_personal_learning(delta: SchemaTransitionSet) -> bool:
    return "learned_skills" in delta.removed_tables


async def _legacy_tables(session: AsyncSession) -> tuple[Table, Table] | None:
    if await session.scalar(text("SELECT to_regclass('public.learned_skills')")) is None:
        return None
    def reflect(connection: Connection) -> tuple[Table, Table]:
        metadata = MetaData()
        return (
            Table("learned_skills", metadata, autoload_with=connection),
            Table("learned_skill_evidences", metadata, autoload_with=connection),
        )
    return await (await session.connection()).run_sync(reflect)


def _renamed_markdown(markdown: str, code: str) -> str:
    import yaml
    lines = markdown.splitlines()
    end = next(index for index in range(1, len(lines)) if lines[index].strip() == "---")
    metadata = yaml.safe_load("\n".join(lines[1:end]))
    metadata["name"] = code
    return "---\n" + yaml.safe_dump(metadata, allow_unicode=True, sort_keys=False) + "---\n" + "\n".join(lines[end + 1:]) + "\n"


def _migration_markdown(old: _LegacySkill, code: str) -> str:
    # One authority for creation and verification. Re-encoding historical YAML
    # differently would mistake retries after a prior publish for operator edits.
    return old.markdown.strip() + "\n" if code == old.code else _renamed_markdown(old.markdown, code)


class _Candidate(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)

    id: str
    owner: int
    code: str
    source_sha256: str
    rendered_sha256: str


class _Cohort(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)

    candidates: list[_Candidate] | None


class _TransferReceipt(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)

    transferred: bool


async def transfer_native_learning(session: AsyncSession) -> bool:
    """Prove byte parity for the complete Rust cohort before publication."""
    validator = runtime_binary(RuntimeFeature.SKILL_LEARNING_NATIVE_VALIDATOR)
    binary = validator or runtime_binary(RuntimeFeature.SKILL_LEARNING_TRANSFER)
    if binary is None:
        return False
    command = "skill-transfer-personal-learning"
    response = await run_postgres_command(
        binary, command, {"operation": "plan"}, timeout=settings.DBADMIN_COMMAND_TIMEOUT_SECONDS,
    )
    proposed = _Cohort.model_validate_json(response).candidates
    if proposed is None:
        return False
    if len(proposed) > 512:
        raise RuntimeError("Invalid native personal Skill cohort")
    tables = await _legacy_tables(session)
    if tables is None:
        return False
    legacy, _ = tables
    bounded = case((func.octet_length(legacy.c.markdown) <= storage.MAX_TEXT_PREVIEW_SIZE, legacy.c.markdown))
    rows = (await session.execute(select(legacy.c.id, legacy.c.agent_id, legacy.c.code, bounded)
                                  .order_by(legacy.c.id).limit(len(proposed) + 1))).all()
    if len(rows) != len(proposed):
        return False
    for (identity, owner, source_code, markdown), candidate in zip(rows, proposed, strict=True):
        if str(identity) != candidate.id or owner != candidate.owner or not isinstance(markdown, str):
            return False
        if sha256(markdown.encode()).hexdigest() != candidate.source_sha256:
            return False
        unchanged_name = candidate.code == source_code
        expected = markdown.strip() + "\n" if unchanged_name else _renamed_markdown(markdown, candidate.code)
        if sha256(expected.encode()).hexdigest() != candidate.rendered_sha256:
            return False
        if unchanged_name and validator is None:
            # Old binaries cannot attest full frontmatter validation for
            # an unchanged copy. Keep the historical guard on those images.
            try:
                storage.metadata_from_markdown(expected, expected_code=candidate.code)
            except ValueError:
                # Let the original handler diagnose or prove its archive.
                # No native transfer has taken place for any cohort member.
                return False
    response = await run_postgres_command(
        binary, command, {"operation": "transfer", "candidates": [item.model_dump() for item in proposed]},
        timeout=settings.DBADMIN_COMMAND_TIMEOUT_SECONDS,
        protected_environment={"GALARIS_DBADMIN_SKILLS_ROOT": settings.GALARIS_SKILLS_ROOT},
    )
    # False is emitted only after the locked, effect-free preflight has
    # declined. An invalid receipt, command failure or timeout never falls back.
    return _TransferReceipt.model_validate_json(response).transferred


async def transfer_with_compatibility(session: AsyncSession, delta: SchemaTransitionSet) -> None:
    if not await transfer_native_learning(session):
        await transfer_personal_learning(session, delta)


async def _install_missing_markdown(owner: int, code: str, label: str, markdown: str) -> None:
    binary = runtime_binary(RuntimeFeature.SKILL_LEARNING_FILE_WRITER)
    if binary is None or len(markdown.encode("utf-8")) > storage.MAX_TEXT_PREVIEW_SIZE:
        # Retain exact behavior and historical file limits on older images.
        await storage.install_markdown(code, label, markdown, owner_agent_id=owner)
        return
    storage.metadata_from_markdown(markdown, expected_code=code)
    frame = json.dumps({
        "owner": owner, "code": code, "nonce": uuid4().hex, "markdown": markdown,
    }, ensure_ascii=False).encode("utf-8") + b"\n"
    try:
        status, output, error = await capture_native_command(
            binary, "skill-materialize-learning-package", frame,
            env={"GALARIS_DBADMIN_SKILLS_ROOT": settings.GALARIS_SKILLS_ROOT},
            timeout=settings.DBADMIN_COMMAND_TIMEOUT_SECONDS,
        )
    except TimeoutError:
        raise RuntimeError("Personal Skill migration file writer did not finish in time") from None
    if status:
        raise RuntimeError(f"Personal Skill migration file writer exited {status}: {error.decode(errors='replace').strip()[-2000:]}")
    try:
        receipt: object = json.loads(output)
    except (UnicodeDecodeError, ValueError):
        raise RuntimeError("Invalid personal Skill migration publication receipt") from None
    if receipt not in ({"state": "published"}, {"state": "already_same"}):
        raise RuntimeError("Invalid personal Skill migration publication receipt")


async def transfer_personal_learning(session: AsyncSession, _delta: SchemaTransitionSet) -> None:
    tables = await _legacy_tables(session)
    if tables is None:
        return
    # Match the Skill domain's write order. Hold the lock through file
    # publication and the relational result, including the final proof check.
    await session.execute(select(func.pg_advisory_xact_lock(SKILL_CATALOGUE_LOCK)))
    legacy, evidence = tables
    offset = 0
    while True:
        rows = (await session.execute(select(legacy).order_by(legacy.c.id).offset(offset).limit(100))).mappings().all()
        if not rows:
            break
        for raw in rows:
            old = _LegacySkill.model_validate(dict(raw))
            target = await session.scalar(select(Skill).where(Skill.learning_key == old.id)
                                          .execution_options(include_historized=True))
            if target is None:
                # A deterministic suffix preserves both packages on an existing homonym.
                code = old.code
                if await session.scalar(select(Skill.id).where(
                    Skill.owner_agent_id == old.agent_id, Skill.code == code,
                ).execution_options(include_historized=True)) is not None:
                    code = f"{old.code[:62].rstrip('-')}-{old.id.hex}"
                markdown = _migration_markdown(old, code)
                target = Skill(
                    code=code, label=old.label, owner_agent_id=old.agent_id,
                    creator_agent_id=old.agent_id, revision=old.revision,
                    learning_key=old.id, learning_origin_code=old.code,
                    learning_positive_weight=old.positive_weight,
                    learning_negative_weight=old.negative_weight,
                    learning_evidence_count=old.evidence_count, learning_score=old.score,
                    learning_last_evidence_at=old.last_evidence_at,
                    created_at=old.created_at, created_by=old.created_by,
                    updated_at=old.updated_at, updated_by=old.updated_by,
                    deleted_at=old.deleted_at, deleted_by=old.deleted_by,
                )
                session.add(target)
                await session.flush()
                path = storage.skill_dir(code, owner_agent_id=old.agent_id)
                if path.exists():
                    if storage.read_text(code, "SKILL.md", owner_agent_id=old.agent_id) != markdown:
                        raise RuntimeError("Conflicting personal skill files; legacy sources preserved")
                else:
                    await _install_missing_markdown(old.agent_id, code, old.label, markdown)
                session.add(AgentSkill(skill_id=target.id, agent_id=old.agent_id, active=not old.suspended))
            for item in (await session.execute(select(evidence).where(
                evidence.c.learned_skill_id == old.id,
            ))).mappings():
                if await session.get(SkillLearningEvidence, item["id"]) is None:
                    fields = dict(item)
                    fields.pop("learned_skill_id")
                    session.add(SkillLearningEvidence(skill_id=target.id, **fields))
            await session.flush()
        offset += len(rows)


async def personal_learning_complete(session: AsyncSession, _delta: SchemaTransitionSet) -> bool:
    tables = await _legacy_tables(session)
    if tables is None:
        return True
    legacy, evidence = tables
    for raw in (await session.execute(select(legacy))).mappings():
        old = _LegacySkill.model_validate(dict(raw))
        target = await session.scalar(select(Skill).where(Skill.learning_key == old.id)
                                      .execution_options(include_historized=True))
        if target is None or (
            target.owner_agent_id, target.label, target.revision, target.learning_origin_code,
            target.learning_positive_weight, target.learning_negative_weight,
            target.learning_evidence_count, target.learning_score, target.deleted_at,
        ) != (
            old.agent_id, old.label, old.revision, old.code, old.positive_weight, old.negative_weight,
            old.evidence_count, old.score, old.deleted_at,
        ):
            return False
        expected = _migration_markdown(old, target.code)
        try:
            if storage.read_text(target.code, "SKILL.md", owner_agent_id=old.agent_id) != expected:
                return False
        except (FileNotFoundError, ValueError):
            return False
        if await session.scalar(select(AgentSkill.active).where(
            AgentSkill.skill_id == target.id, AgentSkill.agent_id == old.agent_id,
        )) != (not old.suspended):
            return False
        for item in (await session.execute(select(evidence).where(evidence.c.learned_skill_id == old.id))).mappings():
            copied = await session.get(SkillLearningEvidence, item["id"])
            if copied is None or copied.skill_id != target.id or any(
                getattr(copied, key) != value for key, value in item.items() if key != "learned_skill_id"
            ):
                return False
    return True
