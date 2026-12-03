"""Synthetic legacy sources survive upgrade failures and become personal packages."""

import asyncio
from dataclasses import replace
from datetime import datetime, timezone
import hashlib
import json
from uuid import UUID, uuid4

import pytest
from sqlalchemy import select, text

from core.dbadmin import DbAdminNativeAction, DbAdminRegistry, SchemaTransitionSet
from core.native_runtime import RuntimeFeature, capture_native_command, runtime_binary
from app.skill import dbadmin, interface, storage, learning_service, learning_upgrade
from app.skill.learning_contracts import LearnedSkillDecision, LearnedSkillOperation
from app.skill.models import AgentSkill, Skill, SkillLearningEvidence
from .test_personal_packages import agents, committed_skill_agents, personal


async def legacy_tables(db):
    await db.execute(text('''CREATE TABLE learned_skills (
        id uuid PRIMARY KEY, agent_id integer NOT NULL REFERENCES agents(id),
        code varchar(100) NOT NULL, label varchar(255) NOT NULL, markdown text NOT NULL,
        description text NOT NULL DEFAULT 'Synthetic learned skill',
        revision integer NOT NULL DEFAULT 2, positive_weight double precision NOT NULL DEFAULT 3,
        negative_weight double precision NOT NULL DEFAULT 0, evidence_count integer NOT NULL DEFAULT 3,
        score double precision NOT NULL DEFAULT 0.8, suspended boolean NOT NULL DEFAULT false,
        last_evidence_at timestamptz, created_at timestamptz NOT NULL DEFAULT now(),
        created_by integer, updated_at timestamptz, updated_by integer, deleted_at timestamptz, deleted_by integer
    )'''))
    await db.execute(text('''CREATE TABLE learned_skill_evidences (
        id uuid PRIMARY KEY, learned_skill_id uuid NOT NULL REFERENCES learned_skills(id),
        source_ref varchar(300) NOT NULL, source_fingerprint varchar(64) NOT NULL,
        operation varchar(20) NOT NULL, polarity varchar(10) NOT NULL,
        weight double precision NOT NULL, confidence double precision NOT NULL,
        evidence_refs jsonb NOT NULL, rationale text NOT NULL, instruction_digest varchar(64) NOT NULL,
        created_at timestamptz NOT NULL DEFAULT now(),
        CONSTRAINT uq_learned_skill_evidence_source UNIQUE (learned_skill_id, source_fingerprint),
        CONSTRAINT ck_learned_skill_evidence_operation CHECK (operation IN ('CREATE', 'REINFORCE', 'REVISE', 'WEAKEN')),
        CONSTRAINT ck_learned_skill_evidence_polarity CHECK (polarity IN ('positive', 'negative')),
        CONSTRAINT ck_learned_skill_evidence_weight CHECK (weight > 0 AND confidence BETWEEN 0 AND 1)
    )'''))


def action():
    # These direct SQLAlchemy tests use the compatibility transaction. The
    # real Atlas test below exercises selection and independent connections.
    return replace(dbadmin._personal_learning_action(), handler=learning_upgrade.transfer_personal_learning)


def compiled_learning_registry() -> DbAdminRegistry:
    contributions = DbAdminRegistry()
    dbadmin.register_dbadmin(contributions)
    (selected,) = (item for item in contributions.actions if item.key == "app.skill.personal_learning")
    assert isinstance(selected, DbAdminNativeAction)
    scoped = DbAdminRegistry()
    scoped.register_action(selected)
    return scoped


@pytest.mark.asyncio
@pytest.mark.parametrize('collision,suspended', [(False, False), (True, True)])
async def test_transfer_preserves_files_provenance_scores_and_disabled_state(db, agents, collision, suspended):
    owner, _, _ = agents
    code = f"learned-{owner.code}-legacy"
    if collision:
        existing = await interface.create_package(personal(code), actor_agent_id=owner.id)
    await legacy_tables(db)
    identity, proof = uuid4(), uuid4()
    markdown = personal(code, body='Legacy verified procedure.').markdown
    await db.execute(text('''INSERT INTO learned_skills(id,agent_id,code,label,markdown,suspended)
        VALUES (:key,:owner,:code,'Legacy procedure',:markdown,:suspended)'''),
        dict(key=identity, owner=owner.id, code=code, markdown=markdown, suspended=suspended))
    await db.execute(text('''INSERT INTO learned_skill_evidences
        (id,learned_skill_id,source_ref,source_fingerprint,operation,polarity,weight,confidence,evidence_refs,rationale,instruction_digest)
        VALUES (:key,:target,:source,:fingerprint,'CREATE','positive',1,0.9,'["tool:0:check"]','Synthetic proof',:digest)'''),
        dict(key=proof, target=identity, source=f'galaris://task/{uuid4()}', fingerprint='a'*64,
             digest=hashlib.sha256(markdown.encode()).hexdigest()))
    migration = action()
    delta = SchemaTransitionSet(removed_tables=frozenset({'learned_skills', 'learned_skill_evidences'}))
    assert migration.predicate(delta) and not migration.predicate(SchemaTransitionSet())
    assert not await migration.postcondition(db, delta)
    await migration.handler(db, delta)
    assert await migration.postcondition(db, delta)
    await migration.handler(db, delta)
    target = await db.scalar(select(Skill).where(Skill.learning_key == identity))
    assert target.owner_agent_id == owner.id and target.learning_score == 0.8
    assert target.learning_evidence_count == 3 and target.revision == 2
    assert (await db.get(SkillLearningEvidence, proof)).skill_id == target.id
    assert 'Legacy verified procedure.' in storage.read_text(target.code, 'SKILL.md', owner_agent_id=owner.id)
    assert await db.scalar(select(AgentSkill.active).where(AgentSkill.skill_id == target.id)) == (not suspended)
    if collision:
        assert target.id != existing.id and target.code != existing.code
        assert storage.read_text(existing.code, 'SKILL.md', owner_agent_id=owner.id) == personal(code).markdown
    # Postcondition checks the actual evidence and bytes, not just a migration marker.
    (storage.skill_dir(target.code, owner_agent_id=owner.id) / 'SKILL.md').write_text(personal(target.code, 'Unexpected edit.').markdown)
    assert not await migration.postcondition(db, delta)
    assert await db.scalar(text('SELECT count(*) FROM learned_skills')) == 1
    # Old checkpointed UUID targets and CREATE codes still address the transferred package,
    # even when its original name belongs to a different personal package.
    for op in (
        LearnedSkillOperation(action='REINFORCE', target_skill_id=identity,
            evidence_refs=['tool:0:check'], rationale='Synthetic late confirmation', confidence=.9),
        LearnedSkillOperation(action='CREATE', code=code, label='Legacy procedure', markdown=markdown,
            evidence_refs=['tool:0:check'], rationale='Synthetic replayed proposal', confidence=.9),
    ):
        await learning_service.apply_learning_decision(agent_id=owner.id,
            source_ref=f'galaris://task/{uuid4()}', source_fingerprint=uuid4().hex * 2,
            allowed_evidence_refs={'tool:0:check'}, evidence_weight=1,
            decision=LearnedSkillDecision(operations=[op]))
    assert target.learning_evidence_count == 5
    if collision:
        assert (await db.get(Skill, existing.id)).learning_last_evidence_at is None


@pytest.mark.asyncio
async def test_failed_file_transfer_keeps_legacy_sources_for_retry(db, agents, monkeypatch):
    owner, _, _ = agents
    await legacy_tables(db)
    await db.execute(text('''INSERT INTO learned_skills(id,agent_id,code,label,markdown)
        VALUES (:key,:owner,'shared-name','Legacy procedure',:markdown)'''),
        dict(key=uuid4(), owner=owner.id, markdown=personal().markdown))
    await db.commit()
    original = storage.install_markdown
    # This failure injection is specifically in the older image's writer.
    monkeypatch.setattr(learning_upgrade, 'runtime_binary', lambda _feature: None)
    async def fail(*args, **kwargs):
        raise OSError('Synthetic file storage failure')
    delta = SchemaTransitionSet(removed_tables=frozenset({'learned_skills'}))
    monkeypatch.setattr(storage, 'install_markdown', fail)
    with pytest.raises(OSError, match='Synthetic file'):
        async with db.begin_nested():
            await action().handler(db, delta)
    assert await db.scalar(text('SELECT count(*) FROM learned_skills')) == 1
    assert not await action().postcondition(db, delta)
    monkeypatch.setattr(storage, 'install_markdown', original)
    await action().handler(db, delta)
    assert await action().postcondition(db, delta)


@pytest.mark.asyncio
async def test_real_dbadmin_contracts_only_after_personal_files_and_evidence_are_verified(
    committed_database, tmp_path, monkeypatch,
):
    """Exercise the real Atlas executable on a disposable clone, including a failed transfer."""
    from core.dbadmin import orchestrator, DbAdminVerdict, DbAdminMode
    from core.user import UserModel
    from app.agent.models import Agent, Title
    factory = committed_database
    # committed_database already binds the Python session factory and the
    # deployment settings used by the independent Rust/Atlas workers.
    monkeypatch.setattr(orchestrator, '_load_contributions', lambda _registry: None)
    monkeypatch.setattr(type(storage.settings), 'GALARIS_SKILLS_ROOT', str(tmp_path / 'skills'))
    async with factory() as session:
        # Start with the actual historical shape, not a target schema that already
        # contains the destination table. Old and new indexes must coexist during expansion.
        await session.execute(text('DROP TABLE skill_learning_evidences'))
        await session.execute(text('''ALTER TABLE skills
            DROP COLUMN learning_key, DROP COLUMN learning_origin_code,
            DROP COLUMN learning_positive_weight, DROP COLUMN learning_negative_weight,
            DROP COLUMN learning_evidence_count, DROP COLUMN learning_score,
            DROP COLUMN learning_last_evidence_at'''))
        user = UserModel(email='learning-upgrade@example.test', hashed_password='synthetic')
        title = Title(label='Synthetic upgrade', gender='N')
        session.add_all([user, title])
        await session.flush()
        owner = Agent(user_id=user.id, title_id=title.id, code='synthetic-upgrade', first_name='Synthetic', last_name='Upgrade')
        session.add(owner)
        await session.flush()
        owner_id = owner.id
        await legacy_tables(session)
        identity = uuid4()
        await session.execute(text('''INSERT INTO learned_skills(id,agent_id,code,label,markdown)
            VALUES (:key,:owner,'shared-name','Legacy procedure',:markdown)'''),
            dict(key=identity, owner=owner.id, markdown=personal().markdown))
        await session.commit()
    registry = compiled_learning_registry()
    conflict = storage.skill_dir("shared-name", owner_agent_id=owner_id) / "SKILL.md"
    conflict.parent.mkdir(parents=True)
    conflict.write_bytes(b"Synthetic conflicting package.")
    failed = await orchestrator.synchronize_database(mode=DbAdminMode.TEST, target_registry=registry)
    assert failed.verdict != DbAdminVerdict.CONVERGED
    async with factory() as session:
        assert await session.scalar(text('SELECT count(*) FROM learned_skills')) == 1
    assert conflict.read_bytes() == b"Synthetic conflicting package."
    conflict.unlink()
    conflict.parent.rmdir()
    result = await orchestrator.synchronize_database(mode=DbAdminMode.TEST, target_registry=registry)
    assert result.verdict == DbAdminVerdict.CONVERGED
    async with factory() as session:
        assert await session.scalar(text("SELECT to_regclass('public.learned_skills')")) is None
        assert await session.scalar(text("SELECT to_regclass('public.learned_skill_evidences')")) is None
        package = await session.scalar(select(Skill).where(Skill.learning_key == identity))
        assert storage.read_text(package.code, 'SKILL.md', owner_agent_id=package.owner_agent_id) == personal().markdown


@pytest.mark.asyncio
@pytest.mark.parametrize("legacy_yaml", ["binary-cyclic-merge", "tagged-set"])
async def test_compiled_learning_action_proves_yaml_archives_before_contract(
    committed_database, tmp_path, monkeypatch, legacy_yaml,
):
    """Atlas cannot contract until the selected cohort proves exact files and rows."""
    from app.agent.models import Agent, Title
    from core.dbadmin import DbAdminActionStatus, DbAdminMode, DbAdminVerdict, orchestrator
    from core.dbadmin.models import DbAdminActionRecord
    from core.user import UserModel

    root = tmp_path / "synthetic-archives"
    monkeypatch.setattr(type(storage.settings), "GALARIS_SKILLS_ROOT", str(root))
    key = "app.skill.personal_learning"
    checksum = "personal-files-evidence-and-suspension-v1"
    registry = compiled_learning_registry()
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _registry: None)
    tagged_set = legacy_yaml == "tagged-set"

    def forbid_compatibility(*_args, **_kwargs):
        raise AssertionError("A compiled migration must not call the legacy Skill transfer")

    monkeypatch.setattr(learning_upgrade, "run_postgres_command", forbid_compatibility)
    monkeypatch.setattr(learning_upgrade, "transfer_personal_learning", forbid_compatibility)
    primary = UUID(int=1)
    opaque = UUID(int=2)
    evidence = uuid4()
    names = ("learned-reprise", "learned-unknown")
    markdown = (
        f"---\nname: {names[0]}\ndescription: 'Historique : été'\n"
        "metadata:\n  authors: [Premier, Deuxième]\n  flags: [yes, false, 'on', 0x10]\n"
        "  nested: [{name: première}, {name: deuxième}]\n"
        "---\n\n# Unicode synthétique\n\nConserver ce texte.\n"
    )
    proven_metadata = (
        "first: &legacy_map {source: Synthetic}\nsecond: &legacy_list [first, second]\n"
        "use_second: *legacy_list\nuse_first: *legacy_map\n"
        "cycle: &legacy_cycle [*legacy_cycle]\n"
        "captured_at: &historic_date 2000-02-29t7:30:01.1234569Z\n"
        "date_replay: *historic_date\n"
        "base: &base {overlap: first, notes: {theme: archive}}\n"
        "extra: &extra {before: 1, overlap: second}\n"
        "merged: {<<: [*base, *extra], final: 2, overlap: override}\n"
        "embedded: &payload !!binary '=c3ludGhl*dGljIQ==!!!'\n"
        "same_payload: *payload\n"
        "self_merge: &self_merge {<<: *self_merge, note: Preserved}\n"
        "mutual: &outer\n  <<: &inner\n    <<: *outer\n    from_inner: 2\n  from_outer: 1\n"
    )
    second_body = (
        f"---\nname: {names[1]}\ndescription: Synthetic archived metadata.\n"
        + ("flags: !!set {example: null, archived: null, prior-name: null}\n" if tagged_set else proven_metadata)
        + "---\n\nSynthetic content.\n"
    )
    async with committed_database() as session:
        await session.execute(text("DROP TABLE skill_learning_evidences"))
        await session.execute(text("""ALTER TABLE skills
            DROP COLUMN learning_key, DROP COLUMN learning_origin_code,
            DROP COLUMN learning_positive_weight, DROP COLUMN learning_negative_weight,
            DROP COLUMN learning_evidence_count, DROP COLUMN learning_score,
            DROP COLUMN learning_last_evidence_at"""))
        manager = UserModel(email="synthetic-learned-archive@example.test", hashed_password="unused")
        role = Title(label="Synthetic archive owner", gender="N")
        session.add_all([manager, role])
        await session.flush()
        owner = Agent(user_id=manager.id, title_id=role.id, code="synthetic-archive",
                      first_name="Synthetic", last_name="Archive")
        session.add(owner)
        await session.flush()
        owner_id = owner.id
        await legacy_tables(session)
        for identity, name, body in zip((primary, opaque), names, (markdown, second_body), strict=True):
            await session.execute(text("""INSERT INTO learned_skills
                (id,agent_id,code,label,markdown,suspended,last_evidence_at,created_at,created_by)
                VALUES (:id,:owner,:code,'Synthetic legacy package',:body,true,
                        '2024-01-03T17:20:00Z','2024-01-02T03:04:05Z',:actor)"""),
                {"id": identity, "owner": owner_id, "code": name, "body": body, "actor": manager.id})
            # Existing current-owner package without the new learning columns.
            await session.execute(text("""INSERT INTO skills
                (owner_agent_id,creator_agent_id,code,label)
                VALUES (:owner,:owner,:code,'Synthetic administrator package')"""),
                {"owner": owner_id, "code": name})
        await session.execute(text("""INSERT INTO learned_skill_evidences
            (id,learned_skill_id,source_ref,source_fingerprint,operation,polarity,
             weight,confidence,evidence_refs,rationale,instruction_digest)
            VALUES (:id,:target,'galaris://task/synthetic','archive-proof','REINFORCE','positive',
                    1.75,0.875,'["synthetic-tool"]','Synthetic proof',:digest)"""),
            {"id": evidence, "target": primary, "digest": hashlib.sha256(markdown.encode()).hexdigest()})
        await session.commit()

    def destination(identity, name):
        code = f"{name}-{identity.hex}"
        return root / ".personal" / str(owner_id) / code / "SKILL.md"

    unchanged = root / ".personal" / str(owner_id) / names[0] / "SKILL.md"
    unchanged.parent.mkdir(parents=True)
    unchanged.write_bytes(personal(names[0], "Administrator's original package.").markdown.encode())
    administrator_bytes = unchanged.read_bytes()
    archived = destination(primary, names[0])
    archived.parent.mkdir(parents=True)
    # A previous Python image published this exact package before a rollback.
    archive_bytes = learning_upgrade._renamed_markdown(markdown, archived.parent.name).encode()
    archived.write_bytes(archive_bytes)
    inode = archived.stat().st_ino
    second_archive = destination(opaque, names[1])
    second_bytes = learning_upgrade._renamed_markdown(second_body, second_archive.parent.name).encode()
    if tagged_set:
        # A previous Python process may emit the same set in a different order.
        first, _, tail = second_bytes.partition(b"flags: !!set\n")
        _, _, body = tail.partition(b"---\n")
        second_bytes = first + b"flags: !!set\n  prior-name: null\n  example: null\n  archived: null\n---\n" + body
    second_archive.parent.mkdir()
    second_archive.write_bytes(b"An administrator edit to the second target package.")
    rejected = await orchestrator.synchronize_database(mode=DbAdminMode.TEST, target_registry=registry)
    assert rejected.verdict != DbAdminVerdict.CONVERGED
    (receipt,) = (action for action in rejected.action_results if action.key == key)
    assert receipt.status == DbAdminActionStatus.FAILED
    assert "Conflicting personal skill files" in receipt.message
    async with committed_database() as session:
        assert await session.scalar(text("SELECT count(*) FROM learned_skills")) == 2
        assert await session.scalar(text("SELECT count(*) FROM learned_skill_evidences")) == 1
        assert await session.scalar(select(Skill.id).where(Skill.learning_key.in_((primary, opaque)))) is None
        assert await session.get(SkillLearningEvidence, evidence) is None
    assert second_archive.read_bytes() == b"An administrator edit to the second target package."
    assert archived.read_bytes() == archive_bytes and archived.stat().st_ino == inode
    # Restore the historical package outside of DbAdmin.
    second_archive.write_bytes(second_bytes)
    alias_inode = second_archive.stat().st_ino
    result = await orchestrator.synchronize_database(mode=DbAdminMode.TEST, target_registry=registry)
    assert result.verdict == DbAdminVerdict.CONVERGED, result.issues
    async with committed_database() as session:
        assert await session.scalar(text("SELECT to_regclass('public.learned_skills')")) is None
        assert await session.scalar(text("SELECT to_regclass('public.learned_skill_evidences')")) is None
        record = await session.get(DbAdminActionRecord, key)
        assert record is not None and record.checksum == checksum and record.status == "applied"
        skill = await session.scalar(select(Skill).where(Skill.learning_key == primary))
        assert skill is not None and skill.owner_agent_id == owner_id == skill.creator_agent_id
        assert skill.learning_origin_code == names[0] and skill.learning_score == 0.8
        assert skill.learning_last_evidence_at == datetime(2024, 1, 3, 17, 20, tzinfo=timezone.utc)
        assert await session.scalar(select(AgentSkill.active).where(
            AgentSkill.skill_id == skill.id, AgentSkill.agent_id == owner_id,
        )) is False
        copied = await session.get(SkillLearningEvidence, evidence)
        assert copied is not None and copied.skill_id == skill.id
        assert copied.evidence_refs == ["synthetic-tool"] and copied.weight == 1.75
        assert copied.instruction_digest == hashlib.sha256(markdown.encode()).hexdigest()
    assert archived.stat().st_ino == inode and archived.read_bytes() == archive_bytes
    assert unchanged.read_bytes() == administrator_bytes
    assert second_archive.read_bytes() == second_bytes
    assert second_archive.stat().st_ino == alias_inode
    if not tagged_set:
        assert b"first: &id002" in second_bytes and b"use_first: *id002" in second_bytes
        assert b"cycle: &id003\n- *id003" in second_bytes
        assert b"captured_at: &id004 2000-02-29 07:30:01.123456+00:00\ndate_replay: *id004" in second_bytes
        assert b"merged:\n  before: 1\n  overlap: override\n  notes: *id005\n  final: 2\n" in second_bytes
        assert b"embedded: !!binary |\n  c3ludGhldGljIQ==\nsame_payload: !!binary |\n  c3ludGhldGljIQ==\n" in second_bytes
        assert b"self_merge:\n  note: Preserved\nmutual:\n  from_outer: 1\n  from_inner: 2\n" in second_bytes


@pytest.mark.asyncio
async def test_native_unchanged_archives_need_no_python_validation_and_retry_without_replacement(
    dbadmin_db, committed_skill_agents, monkeypatch,
):
    import yaml
    from core.dbadmin import DbAdminActionStatus, DbAdminMode, DbAdminVerdict, orchestrator

    db = dbadmin_db
    owner, _, _ = committed_skill_agents
    owner_id = owner.id
    names = ("learned-unchanged-first", "learned-unchanged-second")
    identities = (UUID(int=1), UUID(int=2))
    sources = (
        f"  \n\ufeff---\nname: {names[0].upper()}\ndescription: 'Archive gardée à l’identique.'\n"
        "metadata: &record {<<: *record, blob: !!binary 'Zg==', day: 2020-07-14}\n"
        "copy: *record\n---\n\nTexte synthétique à conserver.\n\n",
        f"---\nname: {names[1]}\ndescription: [a, b]\n"
        "base: &options {weight: 1.5, tags: [first, second]}\n"
        "options: {<<: *options, weight: 2}\n---\nSecond synthetic archive.\n",
    )
    expected = tuple((source.strip() + "\n").encode() for source in sources)
    evidence = uuid4()
    await legacy_tables(db)
    for identity, name, source, archived in zip(identities, names, sources, expected, strict=True):
        storage.metadata_from_markdown(archived.decode(), expected_code=name)
        await db.execute(text("""INSERT INTO learned_skills(id,agent_id,code,label,markdown,suspended)
            VALUES (:id,:owner,:code,'Synthetic unchanged package',:body,true)"""),
            {"id": identity, "owner": owner_id, "code": name, "body": source})
    await db.execute(text("""INSERT INTO learned_skill_evidences
        (id,learned_skill_id,source_ref,source_fingerprint,operation,polarity,
         weight,confidence,evidence_refs,rationale,instruction_digest)
        VALUES (:id,:target,'galaris://task/synthetic','unchanged-proof','CREATE','positive',
                1.5,0.875,'["synthetic-tool"]','Synthetic proof',:digest)"""),
        {"id": evidence, "target": identities[0], "digest": hashlib.sha256(sources[0].encode()).hexdigest()})
    await db.commit()
    files = tuple(storage.skill_dir(name, owner_agent_id=owner_id) / "SKILL.md" for name in names)
    edited = b"An administrator edit to the second synthetic archive."
    for path, body in zip(files, (expected[0], edited), strict=True):
        path.parent.mkdir(parents=True)
        path.write_bytes(body)
    inodes = tuple(path.stat().st_ino for path in files)

    def forbid_python(*_args, **_kwargs):
        raise AssertionError("Native validation must not call PyYAML or the legacy handler")

    monkeypatch.setattr(learning_upgrade, "_renamed_markdown", forbid_python)
    monkeypatch.setattr(learning_upgrade, "transfer_personal_learning", forbid_python)
    monkeypatch.setattr(storage, "metadata_from_markdown", forbid_python)
    monkeypatch.setattr(yaml, "safe_load", forbid_python)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _registry: None)
    assert runtime_binary(RuntimeFeature.SKILL_LEARNING_NATIVE_VALIDATOR) is not None
    registry = compiled_learning_registry()
    rejected = await orchestrator.synchronize_database(mode=DbAdminMode.TEST, target_registry=registry)
    assert rejected.verdict != DbAdminVerdict.CONVERGED
    (failure,) = rejected.action_results
    assert failure.status == DbAdminActionStatus.FAILED
    assert "Conflicting personal skill files" in failure.message
    assert await db.scalar(text("SELECT count(*) FROM learned_skills")) == 2
    assert await db.scalar(text("SELECT count(*) FROM learned_skill_evidences")) == 1
    assert await db.scalar(select(Skill.id).where(Skill.learning_key.in_(identities))) is None
    assert await db.get(SkillLearningEvidence, evidence) is None
    assert (files[0].read_bytes(), files[1].read_bytes()) == (expected[0], edited)
    assert tuple(path.stat().st_ino for path in files) == inodes
    await db.commit()

    files[1].write_bytes(expected[1])  # Restore the historical bytes outside of the migration.
    resumed = await orchestrator.synchronize_database(mode=DbAdminMode.TEST, target_registry=registry)
    assert resumed.verdict == DbAdminVerdict.CONVERGED, resumed.issues
    assert tuple(path.read_bytes() for path in files) == expected
    assert tuple(path.stat().st_ino for path in files) == inodes
    assert await db.scalar(text("SELECT to_regclass('public.learned_skills')")) is None
    assert await db.scalar(text("SELECT to_regclass('public.learned_skill_evidences')")) is None
    primary = await db.scalar(select(Skill).where(Skill.learning_key == identities[0]))
    assert primary is not None and primary.owner_agent_id == owner_id == primary.creator_agent_id
    assert primary.code == names[0]
    copied = await db.get(SkillLearningEvidence, evidence)
    assert copied is not None and copied.skill_id == primary.id
    assert await db.scalar(select(AgentSkill.active).where(
        AgentSkill.skill_id == primary.id, AgentSkill.agent_id == owner_id,
    )) is False


@pytest.mark.asyncio
async def test_invalid_unchanged_learning_source_keeps_historical_validation_before_contract(
    dbadmin_db, committed_skill_agents, monkeypatch,
):
    """Unchanged bytes alone are not authorization to publish invalid historical YAML."""
    from core.dbadmin import DbAdminActionStatus, DbAdminMode, DbAdminVerdict, orchestrator

    db = dbadmin_db
    owner, _, _ = committed_skill_agents
    owner_id = owner.id
    code = "learned-invalid-archive"
    identity = uuid4()
    invalid = (
        f"---\nname: {code}\ndescription: Synthetic invalid historical body.\n"
        "data: !!binary 'Zg='\n---\nProcedure.\n"
    )
    await legacy_tables(db)
    await db.execute(text("""INSERT INTO learned_skills(id,agent_id,code,label,markdown)
        VALUES (:id,:owner,:code,'Synthetic invalid legacy package',:body)"""),
        {"id": identity, "owner": owner_id, "code": code, "body": invalid})
    await db.commit()
    path = storage.skill_dir(code, owner_agent_id=owner_id) / "SKILL.md"
    assert not path.exists()
    assert runtime_binary(RuntimeFeature.SKILL_LEARNING_NATIVE_VALIDATOR) is not None
    def forbid_compatibility(*_args, **_kwargs):
        raise AssertionError("Malformed sources must fail closed in the compiled migration")

    monkeypatch.setattr(learning_upgrade, "run_postgres_command", forbid_compatibility)
    monkeypatch.setattr(learning_upgrade, "transfer_personal_learning", forbid_compatibility)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _registry: None)
    registry = compiled_learning_registry()
    duplicate_anchor = invalid.replace("data: !!binary 'Zg='", "data: &same a\nother: &same b")
    for malformed in (invalid, duplicate_anchor):
        with pytest.raises(ValueError, match="Frontmatter YAML invalide"):
            storage.metadata_from_markdown(malformed, expected_code=code)
        await db.execute(text("UPDATE learned_skills SET markdown = :body WHERE id = :id"),
                         {"body": malformed, "id": identity})
        await db.commit()
        failed = await orchestrator.synchronize_database(mode=DbAdminMode.TEST, target_registry=registry)
        assert failed.verdict != DbAdminVerdict.CONVERGED
        (receipt,) = failed.action_results
        assert receipt.status == DbAdminActionStatus.FAILED
        assert "Historical personal Skill source or destination is invalid" in receipt.message
        assert await db.scalar(text("SELECT count(*) FROM learned_skills")) == 1
        assert await db.scalar(text("SELECT to_regclass('public.learned_skill_evidences')")) is not None
        assert await db.scalar(select(Skill.id).where(Skill.learning_key == identity)) is None
        assert not path.exists()

    # A corrected source is still transferable through the unchanged path.
    corrected = invalid.replace("Zg=", "Zg==")
    await db.execute(text("UPDATE learned_skills SET markdown = :body WHERE id = :id"),
                     {"body": corrected, "id": identity})
    await db.commit()
    resumed = await orchestrator.synchronize_database(mode=DbAdminMode.TEST, target_registry=registry)
    assert resumed.verdict == DbAdminVerdict.CONVERGED, resumed.issues
    assert path.read_bytes() == corrected.encode()
    assert await db.scalar(text("SELECT to_regclass('public.learned_skills')")) is None


@pytest.mark.asyncio
async def test_native_learning_preparation_bounds_expanded_yaml_without_effects(
    dbadmin_db, committed_skill_agents,
):
    db = dbadmin_db
    owner, _, _ = committed_skill_agents
    owner_id = owner.id
    code = "learned-yaml-budget"
    identity = uuid4()
    await legacy_tables(db)
    db.add(Skill(code=code, label="Existing synthetic package", owner_agent_id=owner_id,
                 creator_agent_id=owner_id))
    await db.execute(text("""INSERT INTO learned_skills(id,agent_id,code,label,markdown)
        VALUES (:id,:owner,:code,'Synthetic YAML merge budget',:body)"""),
        {"id": identity, "owner": owner_id, "code": code, "body": personal(code).markdown})
    await db.commit()
    chosen = f"{code}-{identity.hex}"
    target = storage.skill_dir(chosen, owner_agent_id=owner_id)
    binary = runtime_binary(RuntimeFeature.SKILL_LEARNING_TRANSFER)
    assert binary is not None

    def markdown(fields, repetitions):
        copies = "".join("- {<<: *base}\n" for _ in range(repetitions))
        return (
            f"---\nname: {code}\ndescription: Synthetic reusable metadata.\n"
            f"base: &base {{{fields}}}\ncopies:\n{copies}---\nBody.\n"
        )

    many_fields = ", ".join(f"field_{index}: value" for index in range(100))
    long_field = "payload: " + "x" * 60_000
    for fields, copies, expected in (
        (many_fields, 160, True),
        (many_fields, 163, False),
        (long_field, 30, True),
        (long_field, 35, False),
    ):
        original = markdown(fields, copies)
        assert len(original.encode()) < 64_000
        await db.execute(text("UPDATE learned_skills SET markdown = :body WHERE id = :id"),
                         {"body": original, "id": identity})
        await db.commit()
        response = await learning_upgrade.run_postgres_command(
            binary, "skill-transfer-personal-learning", {"operation": "plan"}, timeout=30,
        )
        candidates = json.loads(response)["candidates"]
        if expected:
            assert [item["code"] for item in candidates] == [chosen]
            assert candidates[0]["rendered_sha256"] == hashlib.sha256(
                learning_upgrade._renamed_markdown(original, chosen).encode()
            ).hexdigest()
        else:
            assert candidates is None
        assert await db.scalar(select(Skill.id).where(Skill.learning_key == identity)) is None
        assert await db.scalar(text("SELECT markdown FROM learned_skills WHERE id = :id"),
                               {"id": identity}) == original
        assert not target.exists()


@pytest.mark.asyncio
async def test_native_skill_learning_writer_preserves_exact_bytes_and_never_replaces_a_live_package(tmp_path):
    binary = runtime_binary(RuntimeFeature.SKILL_LEARNING_FILE_WRITER)
    assert binary is not None
    root = tmp_path / "synthetic-skills"
    code = "native-learning-fixture"
    markdown = "---\nname: native-learning-fixture\ndescription: 'Syntaxe : été .'\n---\n\nTexte synthétique.\n"
    target = root / ".personal" / "17" / code

    async def publish(body, *, slug=code):
        response = await capture_native_command(
            binary, "skill-materialize-learning-package",
            json.dumps({"owner": 17, "code": slug, "nonce": uuid4().hex, "markdown": body},
                       ensure_ascii=False).encode() + b"\n",
            env={"GALARIS_DBADMIN_SKILLS_ROOT": str(root)}, timeout=10,
        )
        return response

    status, stdout, stderr = await publish(markdown)
    assert status == 0 and not stderr and json.loads(stdout) == {"state": "published"}
    published = target / "SKILL.md"
    original = published.stat()
    assert published.read_bytes() == markdown.encode()
    (target / "notes.bin").write_bytes(b"synthetic extra asset")

    status, stdout, stderr = await publish(markdown)
    assert status == 0 and not stderr and json.loads(stdout) == {"state": "already_same"}
    assert published.stat().st_ino == original.st_ino
    status, stdout, stderr = await publish(markdown + "Synthetic different edit.\n")
    assert status != 0 and not stdout and b"legacy sources preserved" in stderr
    assert published.read_bytes() == markdown.encode()
    assert published.stat().st_ino == original.st_ino
    assert (target / "notes.bin").read_bytes() == b"synthetic extra asset"
    assert not list((root / ".staging").iterdir())

    outside = tmp_path / "unrelated"
    outside.mkdir()
    (target.parent / "symlink-package").symlink_to(outside, target_is_directory=True)
    status, stdout, _ = await publish(markdown, slug="symlink-package")
    assert status != 0 and not stdout and not list(outside.iterdir())

    race = "concurrent-learning-publication"
    first = markdown.replace(code, race)
    second = first + "Synthetic competing write.\n"
    results = await asyncio.gather(publish(first, slug=race), publish(second, slug=race))
    winners = [body for body, (status, _, _) in zip((first, second), results, strict=True) if status == 0]
    assert len(winners) == 1
    assert (target.parent / race / "SKILL.md").read_bytes() == winners[0].encode()
    assert not list((root / ".staging").iterdir())


@pytest.mark.asyncio
async def test_skill_learning_native_publication_reuses_exact_legacy_yaml_after_evidence_rollback(
    db, agents, monkeypatch,
):
    owner, _, _ = agents
    code = "learned-synthetic-native"
    existing = await interface.create_package(personal(code, "Existing administrator content."), actor_agent_id=owner.id)
    delta = SchemaTransitionSet(removed_tables=frozenset({"learned_skills", "learned_skill_evidences"}))
    await legacy_tables(db)
    identity, proof = uuid4(), uuid4()
    markdown = (
        f"---\nname: {code}\ndescription: 'Historique : été'\n"
        "metadata:\n  authors: [Premier, Deuxième]\n  flags: [yes, false]\n"
        "---\n\n# Unicode synthétique\n\nConserver ce texte.\n"
    )
    await db.execute(text("""INSERT INTO learned_skills(id,agent_id,code,label,markdown,suspended)
        VALUES (:key,:owner,:code,'Synthetic learning transfer',:markdown,true)"""),
        {"key": identity, "owner": owner.id, "code": code, "markdown": markdown})
    await db.execute(text("""INSERT INTO learned_skill_evidences
        (id,learned_skill_id,source_ref,source_fingerprint,operation,polarity,weight,confidence,evidence_refs,rationale,instruction_digest)
        VALUES (:key,:target,:source,:fingerprint,'CREATE','positive',1,0.9,'["tool:0:check"]','Synthetic proof',:digest)"""),
        {"key": proof, "target": identity, "source": f"galaris://task/{uuid4()}", "fingerprint": "b" * 64,
         "digest": hashlib.sha256(markdown.encode()).hexdigest()})
    await db.execute(text("""ALTER TABLE skill_learning_evidences
        ADD CONSTRAINT synthetic_refuse_native_publication_proof CHECK (rationale <> 'Synthetic proof') NOT VALID"""))
    await db.commit()
    native = runtime_binary(RuntimeFeature.SKILL_LEARNING_FILE_WRITER)
    assert native is not None
    commands = []
    writer = learning_upgrade.capture_native_command

    async def record(*args, **kwargs):
        commands.append(args[1])
        return await writer(*args, **kwargs)

    monkeypatch.setattr(learning_upgrade, "capture_native_command", record)
    from sqlalchemy.exc import IntegrityError
    migration = action()
    with pytest.raises(IntegrityError, match="synthetic_refuse_native_publication_proof"):
        async with db.begin_nested():
            await migration.handler(db, delta)
    assert commands == ["skill-materialize-learning-package"]
    assert await db.scalar(select(Skill.id).where(Skill.learning_key == identity)) is None
    assert await db.scalar(text("SELECT count(*) FROM learned_skills")) == 1
    assert await db.scalar(text("SELECT count(*) FROM learned_skill_evidences")) == 1
    chosen = f"{code}-{identity.hex}"
    published = storage.skill_dir(chosen, owner_agent_id=owner.id) / "SKILL.md"
    exact = learning_upgrade._renamed_markdown(markdown, chosen).encode()
    original = published.stat()
    assert published.read_bytes() == exact
    assert storage.read_text(existing.code, "SKILL.md", owner_agent_id=owner.id) == personal(code, "Existing administrator content.").markdown

    await db.execute(text("ALTER TABLE skill_learning_evidences DROP CONSTRAINT synthetic_refuse_native_publication_proof"))
    await migration.handler(db, delta)
    assert await migration.postcondition(db, delta)
    assert commands == ["skill-materialize-learning-package"]
    target = await db.scalar(select(Skill).where(Skill.learning_key == identity))
    assert target is not None and target.code == chosen and target.owner_agent_id == owner.id
    assert await db.scalar(select(AgentSkill.active).where(AgentSkill.skill_id == target.id)) is False
    assert (await db.get(SkillLearningEvidence, proof)).skill_id == target.id
    assert published.stat().st_ino == original.st_ino and published.read_bytes() == exact
