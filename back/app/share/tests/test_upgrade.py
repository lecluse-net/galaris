"""Atlas upgrades batched legacy Process ACLs without changing sources.

Historical Document/Memory separation and its ACLs are exercised through the
real Atlas pipeline in app/document/tests/test_independence_upgrade.py. Dataset
conversion and populated FK redirection are covered in test_typed_document_upgrade;
its legacy ACL transfer matrix is covered in this package's test_sharing. Memory
is private in the target schema and no longer has a share owner or grant ORM.
"""

import json
from uuid import NAMESPACE_URL, uuid4, uuid5

import pytest
from sqlalchemy import select, text

from app.agent import Agent
from app.agent.models import Title
from app.process.models import ProcessDefinition, ProcessDefinitionGrant
from app.share.dbadmin import register_dbadmin
from app.share.migration import complete, transfer
from app.services import ServiceModel
from core import settings
from core.database import run_postgres_command
from core.dbadmin import DbAdminNativeAction, DbAdminRegistry, DbAdminVerdict, orchestrator
from core.team import TeamModel
from core.user import UserModel


async def sources(session):
    return {
        table: list(
            (
                await session.execute(
                    text(
                        f"SELECT to_jsonb(r) - 'share_id' - 'share_kind' FROM {table} r ORDER BY id"
                    )
                )
            ).scalars()
        )
        for table in (
            "process_definitions",
            "process_definition_grants",
        )
    }


@pytest.mark.asyncio
async def test_populated_legacy_upgrade_keeps_exact_rights_sources_and_replays_after_atlas_expansion(
    committed_database,
    monkeypatch,
):
    isolated_engine = committed_database.kw["bind"]
    monkeypatch.setattr(settings, "POSTGRES_DB", isolated_engine.url.database)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    expected = {}
    async with committed_database() as db:
        manager = UserModel(
            email="synthetic-upgrade-owner@example.test",
            hashed_password="unused",
            is_active=True,
        )
        recipient = UserModel(
            email="synthetic-upgrade-reader@example.test",
            hashed_password="unused",
            is_active=True,
        )
        title = Title(label="Synthetic historical sharing", gender="X")
        owner = Agent(
            user=manager,
            title=title,
            code="synthetic-upgrade-owner",
            first_name="Synthetic",
            last_name="Owner",
            agent_driver="internal",
        )
        peer = Agent(
            user=recipient,
            title=title,
            code="synthetic-upgrade-reader",
            first_name="Synthetic",
            last_name="Reader",
            agent_driver="internal",
        )
        team = TeamModel(name="Synthetic historical recipients")
        db.add_all([owner, peer, team])
        await db.flush()
        tool = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "galaris"))
        for index in range(121):
            public = index % 3
            groups = (index // 3) % 3 if public == 0 else 0
            row = ProcessDefinition(
                agent_id=owner.id,
                service_id=tool,
                label=f"Synthetic legacy workflow {index}",
                engine_process_id=f"legacy_{index}",
                code=f"legacy_{index}",
                bpmn_xml="<synthetic/>",
            )
            db.add(row)
            await db.flush()
            if index % 5 == 0:
                row.soft_delete()
            grants = set()
            for principal, identity, write in (
                ("agent", peer.id, bool(index % 2)),
                ("user", recipient.id, not bool(index % 2)),
                ("team", team.id, bool(index % 3)),
            ):
                grant = ProcessDefinitionGrant(
                    can_write=write,
                    **{"process_id": row.id, principal + "_id": identity},
                )
                db.add(grant)
                grants.add((principal, identity, write))
            await db.flush()
            await db.execute(
                text("UPDATE process_definitions SET global_access = :public, group_access = :groups WHERE id = :id"),
                {"id": row.id, "public": public, "groups": groups},
            )
            expected[("process_definitions", str(row.id))] = (public, groups, grants)
        await db.commit()
        before = await sources(db)
        for table in ("documents", "document_tags", "datasets", "process_definitions"):
            await db.execute(
                text(
                    f"ALTER TABLE {table} DROP COLUMN share_id CASCADE, DROP COLUMN share_kind CASCADE"
                )
            )
        await db.execute(text("ALTER TABLE document_sharing_intents DROP CONSTRAINT document_sharing_intents_share_id_fkey"))
        await db.execute(text("DROP TABLE share_effective_access, share_grants, share_configs"))
        await db.commit()
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    result = await orchestrator.synchronize_database(target_registry=registry)
    assert result.verdict is DbAdminVerdict.CONVERGED
    async with committed_database() as db:
        assert await complete(db)
        assert await sources(db) == before
        for (table, identity), (public, groups, grants) in expected.items():
            policy = (
                await db.execute(
                    text(f"""SELECT s.id, s.global_access, s.group_access FROM {table} r
                JOIN share_configs s ON s.id = r.share_id WHERE r.id::text = :id"""),
                    {"id": identity},
                )
            ).one()
            assert (policy.global_access, policy.group_access) == (public, groups)
            actual = set()
            for grant in (
                await db.execute(
                    text(
                        "SELECT agent_id,user_id,team_id,can_write FROM share_grants WHERE share_id = :id"
                    ),
                    {"id": policy.id},
                )
            ).mappings():
                principal = next(
                    kind
                    for kind in ("agent", "user", "team")
                    if grant[kind + "_id"] is not None
                )
                actual.add((principal, grant[principal + "_id"], grant["can_write"]))
            assert actual == grants
        assert (
            await db.scalar(
                text(
                    "SELECT count(*) FROM information_schema.columns WHERE table_schema='public' AND table_name IN ('memory_items','documents','datasets','process_definitions') AND column_name IN ('share_id','share_kind') AND is_nullable='YES'"
                )
            )
            == 0
        )
        assert await db.scalar(text("SELECT count(*) FROM share_configs")) == 121
    replay = await orchestrator.synchronize_database(target_registry=registry)
    assert replay.verdict is DbAdminVerdict.CONVERGED
    async with committed_database() as db:
        assert await sources(db) == before
        assert await db.scalar(text("SELECT count(*) FROM share_configs")) == 121


async def _expanded_legacy_sharing(db):
    user = UserModel(email="synthetic-native-share@example.test", hashed_password="unused")
    title = Title(label="Synthetic ACLs", gender="X")
    owner = Agent(user=user, title=title, code="synthetic-native-share", first_name="Synthetic", last_name="Owner")
    team = TeamModel(name="Synthetic native ACL recipients")
    db.add_all([owner, team])
    await db.flush()
    document, linked_document, memory, tag, dataset = (uuid4() for _ in range(5))
    for table in ("documents", "document_tags", "datasets", "process_definitions"):
        await db.execute(text(f"ALTER TABLE {table} ALTER COLUMN share_id DROP NOT NULL, ALTER COLUMN share_kind DROP NOT NULL"))
    await db.execute(text("ALTER TABLE memory_items ADD COLUMN share_id UUID, ADD COLUMN share_kind VARCHAR(30)"))
    await db.execute(text("""
        ALTER TABLE documents DROP CONSTRAINT ck_documents_visibility,
            ADD COLUMN memory_item_id UUID, ADD COLUMN global_access INTEGER, ADD COLUMN group_access INTEGER
    """))
    for relation, principal in (("memory_item_grants", "agent"), ("document_user_grants", "user"), ("document_team_grants", "team")):
        await db.execute(text(f"CREATE TABLE {relation} (item_id UUID, {principal}_id INTEGER, can_write BOOLEAN)"))
    await db.execute(text("ALTER TABLE dataset_grants DROP CONSTRAINT dataset_grants_dataset_id_fkey"))
    await db.execute(text("ALTER TABLE dataset_grants ADD FOREIGN KEY (dataset_id) REFERENCES datasets(id)"))
    await db.execute(text("""
        INSERT INTO memory_items (id, node_kind, owner_agent_id, resource_id, content_hash)
        VALUES (:id, 'document', :agent, 'synthetic-memory-ancestor', 'synthetic')
    """), {"id": memory, "agent": owner.id})
    await db.execute(text("""
        INSERT INTO documents (id, title, provider_code, resource_id, content, content_hash, owner_agent_id,
                               memory_item_id, visibility, global_access, group_access)
        VALUES (:document, 'Synthetic public', 'native', 'synthetic-public', '<p>Synthetic</p>', 'synthetic', :agent,
                NULL, 'public', 0, NULL),
               (:linked, 'Synthetic linked', 'native', 'synthetic-linked', '<p>Synthetic</p>', 'synthetic', :agent,
                :memory, 'private', 2, 1)
    """), {"document": document, "linked": linked_document, "memory": memory, "agent": owner.id})
    await db.execute(text("""
        INSERT INTO document_tags (id, user_id, name) VALUES (:tag, :user, 'Synthetic tag')
    """), {"tag": tag, "user": user.id})
    await db.execute(text("""
        INSERT INTO datasets (id, owner_agent_id, title, content, group_access, deleted_at)
        VALUES (:dataset, :agent, 'Synthetic deleted Dataset', '{}', 2, now())
    """), {"dataset": dataset, "agent": owner.id})
    for relation, principal, identity, write in (
        ("memory_item_grants", "agent", owner.id, True),
        ("document_user_grants", "user", user.id, False),
        ("document_team_grants", "team", team.id, True),
    ):
        await db.execute(text(f"INSERT INTO {relation} (item_id, {principal}_id, can_write) VALUES (:memory, :id, :write)"),
                         {"memory": memory, "id": identity, "write": write})
    await db.execute(text("INSERT INTO dataset_grants (id, dataset_id, team_id, can_write) VALUES (:id, :dataset, :team, false)"),
                     {"id": uuid4(), "dataset": dataset, "team": team.id})
    await db.execute(text("""
        INSERT INTO process_definitions (agent_id, service_id, label, engine_process_id, code, global_access, group_access, deleted_at)
        SELECT :owner, s.id, 'Synthetic Process ACL', 'synthetic-acl-' || n, 'synthetic-acl-' || n,
               0, n % 3, CASE WHEN n % 5 = 0 THEN now() END
        FROM public.services s, generate_series(1, 105) n WHERE s.code = 'galaris' ORDER BY n
    """), {"owner": owner.id})
    await db.execute(text("""
        INSERT INTO process_definition_grants (process_id, user_id, can_write)
        SELECT id, :user, true FROM process_definitions WHERE code LIKE 'synthetic-acl-%'
    """), {"user": user.id})
    last_process = await db.scalar(text("SELECT max(id) FROM process_definitions WHERE code LIKE 'synthetic-acl-%'"))
    return document, linked_document, memory, tag, dataset, last_process


async def _policy_snapshot(db):
    statements = {
        "configs": "SELECT id, resource_kind, global_access, group_access, revision, legacy_acl_hash FROM share_configs ORDER BY id",
        "grants": "SELECT id, share_id, agent_id, user_id, team_id, can_write FROM share_grants ORDER BY id",
    }
    for table in ("documents", "document_tags", "memory_items", "datasets", "process_definitions"):
        statements[table] = f"SELECT id, share_id, share_kind, deleted_at FROM {table} ORDER BY id"
    return {key: (await db.execute(text(statement))).all() for key, statement in statements.items()}


@pytest.mark.asyncio
async def test_compiled_acl_transfer_matches_python_ids_and_hashes_after_late_interruption(committed_database):
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    (action,) = registry.actions
    if not isinstance(action, DbAdminNativeAction):
        pytest.skip("This image has no compiled resource ACL action")

    async def execute(delta):
        return json.loads(await run_postgres_command("/usr/local/bin/galaris-runtime", "dbadmin-run-native-action", {
            "key": action.key, "phase": action.phase.value, "delta": delta,
        }, timeout=40))

    async with committed_database.begin() as db:
        document, linked, memory, tag, dataset, last_process = await _expanded_legacy_sharing(db)
        old_sources = await sources(db)
        before = await _policy_snapshot(db)

    # Compute the expected policy, grants, hashes, IDs and attachment state by
    # running the actual old implementation and rolling back its effects.
    async with committed_database() as db:
        transaction = await db.begin()
        await transfer(db)
        assert await complete(db)
        expected = await _policy_snapshot(db)
        await transaction.rollback()

    collision = uuid5(NAMESPACE_URL, f"galaris:sharing:process_definitions:{last_process}")
    async with committed_database.begin() as db:
        await db.execute(text("""
            INSERT INTO share_configs (id, resource_kind, global_access, group_access, legacy_acl_hash)
            VALUES (:id, 'process', 0, 0, 'synthetic-prior-identity')
        """), {"id": collision})
        before_conflict = await _policy_snapshot(db)
    # The final Process crosses the 100-row batch boundary. Its conflicting
    # pre-existing identity fails after earlier Documents and Processes copy.
    delta = {"added_columns": ["document_tags.share_id"]}
    failure = await execute(delta)
    assert failure["status"] == "failed"
    assert "Legacy sharing identity conflicts" in failure["message"]
    async with committed_database.begin() as db:
        assert await _policy_snapshot(db) == before_conflict
        assert await sources(db) == old_sources
        assert await db.scalar(text("SELECT status FROM dbadmin_actions WHERE key = :key"), {"key": action.key}) == "failed"
        await db.execute(text("DELETE FROM share_configs WHERE id = :id"), {"id": collision})
        assert await _policy_snapshot(db) == before

    # The schema delta is no longer available on restart. The unfinished
    # receipt must resume the same atomic transfer.
    assert (await execute({}))["status"] == "applied"
    async with committed_database.begin() as db:
        assert await _policy_snapshot(db) == expected
        assert await complete(db)
        assert await sources(db) == old_sources
        policies = {(row.id, row.resource_kind): (row.global_access, row.group_access) for row in expected["configs"]}
        assert policies[uuid5(NAMESPACE_URL, f"galaris:sharing:documents:{document}"), "document"] == (1, 0)
        assert policies[uuid5(NAMESPACE_URL, f"galaris:sharing:document_tags:{tag}"), "document"] == (0, 0)
        assert policies[uuid5(NAMESPACE_URL, f"galaris:sharing:datasets:{dataset}"), "dataset"] == (0, 2)
        shared = uuid5(NAMESPACE_URL, f"galaris:sharing:memory_items:{memory}")
        assert policies[shared, "document"] == (2, 1)
        assert await db.scalar(text("SELECT share_id FROM documents WHERE id = :id"), {"id": linked}) == shared
        await db.execute(text("DELETE FROM share_grants WHERE share_id = :id AND team_id IS NOT NULL"), {"id": shared})
        revoked = await _policy_snapshot(db)
    assert (await execute(delta))["status"] == "already_satisfied"
    async with committed_database() as db:
        assert await _policy_snapshot(db) == revoked
        assert await sources(db) == old_sources
