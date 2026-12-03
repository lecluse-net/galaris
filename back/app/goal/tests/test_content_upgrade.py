"""The current HTML survives the Document-to-Goal contraction atomically."""

from hashlib import sha256
from pathlib import Path
from uuid import UUID, uuid4

import pytest
from sqlalchemy import text

from app.agent import Agent, Title
from app.document import DocumentTag, DocumentTagAssignment
from app.document.document_service import create_document
from app.goal.dbadmin import register_dbadmin
from app.goal.models import Goal
from app.memory.models import MemoryItem
from app.share import ShareGrant
from core.database import get_db_session
from core.dbadmin import (
    DbAdminAction, DbAdminActionStatus, DbAdminPhase, DbAdminRegistry, DbAdminVerdict,
    SchemaTransitionSet, orchestrator,
)
from core.dbadmin.actions import run_actions, stage_actions
from core.settings import settings
from core.user import UserModel


PARTIAL_FAILURES = {
    "non_text": "source is not text",
    "missing": "source Document is missing",
    "shared": "also used for tracking",
    "divergent": "current contents differ",
}


@pytest.fixture
def write_resource():
    assert settings.APP_ENV == "test"
    paths = []

    def write(pointer: UUID, content: str, *, managed: bool) -> None:
        # The packaged binary reads the mounted stores, not Python's
        # per-test monkeypatch of Galaris's immutable file-root setting.
        if managed:
            path = Path("/data/files") / pointer.hex[:2] / pointer.hex[2:4] / str(pointer)
        else:
            path = Path("/data/memory") / pointer.hex[:2] / str(pointer)
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("x", encoding="utf-8") as resource:
            paths.append(path)
            resource.write(content)

    try:
        yield write
    finally:
        for path in paths:
            path.unlink(missing_ok=True)


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", [
    "inline", "staged", "native_before_managed", "managed_fallback", "revision_before_file", "memory_before_file",
    *PARTIAL_FAILURES,
])
async def test_real_schema_upgrade_preserves_tracking_and_resumes_after_failure(
    committed_database, monkeypatch, write_resource, scenario,
):
    engine = committed_database.kw["bind"]
    monkeypatch.setattr(settings, "POSTGRES_DB", engine.url.database)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    descriptions, tracking_ids = [], []
    expected = ["<p>Objective 1 — é</p>", "<p>Objective 2 — é</p>"]
    # Verify the original install/staging/contraction journeys through Atlas.
    # Exercise the extra source selection cases at the already-expanded phase,
    # where the identical compiled action owns the transaction and receipt.
    whole_upgrade = scenario in {"inline", "staged", "non_text"}
    legacy_memory_pointer = uuid4() if scenario == "memory_before_file" else None
    async with get_db_session() as db:
        user = UserModel(email="synthetic-goal-upgrade@example.test", hashed_password="unused", is_active=True)
        title = Title(label="Synthetic title", gender="M")
        db.add_all([user, title])
        await db.flush()
        agent = Agent(user_id=user.id, title_id=title.id, code="synthetic-upgrade",
            first_name="Synthetic", last_name="Owner", agent_driver="internal")
        db.add(agent)
        await db.flush()
        folder = DocumentTag(user_id=user.id, name="Personal filing")
        db.add(folder)
        await db.flush()
        for index, content in enumerate(expected, start=1):
            description = await create_document(owner_agent_id=agent.id,
                title=f"Synthetic description {index}", content=content,
                task_id=None, deletion_protected=True)
            tracking = await create_document(owner_agent_id=agent.id,
                title=f"Synthetic tracking {index}", content=f"<p>Progress {index}</p>",
                task_id=None, deletion_protected=True)
            descriptions.append(description.id)
            tracking_ids.append(tracking.id)
            db.add(Goal(id=UUID(int=index), title=f"Synthetic Goal {index}", agent_id=agent.id,
                description="", tracking_document_id=tracking.id))
            db.add_all([
                DocumentTagAssignment(tag_id=folder.id, document_id=tracking.id),
                ShareGrant(share_id=tracking.share_id, user_id=user.id, can_write=False),
            ])
        if legacy_memory_pointer is not None:
            db.add(MemoryItem(owner_agent_id=agent.id, node_kind="memory", title="Synthetic legacy alias",
                provider_code="native", resource_id=str(legacy_memory_pointer), content=expected[1],
                content_hash=sha256(expected[1].encode()).hexdigest(), content_type="text", media_type="text/html"))

    async def tracking_snapshot(connection):
        # Compare stored tracking resources, revisions, ACLs and personal filing.
        predicates = {
            "documents": "id=ANY(:ids)",
            "document_revisions": "document_id=ANY(:ids)",
            "share_configs": "id IN (SELECT share_id FROM documents WHERE id=ANY(:ids))",
            "share_grants": "share_id IN (SELECT share_id FROM documents WHERE id=ANY(:ids))",
            "document_tags": "id=:folder",
            "document_tag_assignments": "document_id=ANY(:ids)",
        }
        return {table: await connection.scalar(text(
            f"SELECT jsonb_agg(to_jsonb(r) ORDER BY r.id) FROM {table} r WHERE {predicate}"
        ), {"ids": tracking_ids, "folder": folder.id}) for table, predicate in predicates.items()}

    async def set_reference(connection, goal: int, source: UUID) -> None:
        await connection.execute(text("UPDATE goals SET description_document_id=:description WHERE id=:id"),
            {"description": source, "id": UUID(int=goal)})

    async with engine.begin() as connection:
        if scenario == "missing":
            # Reconstitute an inconsistent historical reference without its FK.
            await connection.execute(text("ALTER TABLE goals ADD COLUMN description_document_id uuid UNIQUE"))
        else:
            await connection.execute(text("ALTER TABLE goals ADD COLUMN description_document_id uuid UNIQUE REFERENCES documents(id)"))
        for index, identity in enumerate(descriptions, start=1):
            await set_reference(connection, index, identity)
        await connection.execute(text("ALTER TABLE goals ALTER COLUMN description_document_id SET NOT NULL"))
        if not whole_upgrade:
            # Reconstruct the temporarily nullable destination after expansion.
            await connection.execute(text("ALTER TABLE goals ALTER COLUMN description DROP NOT NULL"))
            await connection.execute(text("UPDATE goals SET description=NULL"))
            if scenario == "divergent":
                # Never silently overwrite a different staged destination.
                await connection.execute(text("UPDATE goals SET description='<p>Different</p>' WHERE id=:id"),
                    {"id": UUID(int=2)})
        else:
            await connection.execute(text("ALTER TABLE goals DROP COLUMN description"))
        # Include a recoverable soft-deleted Goal in every transfer.
        await connection.execute(text("UPDATE goals SET deleted_at=now() WHERE id=:id"), {"id": UUID(int=2)})
        if scenario == "non_text":
            await connection.execute(text("UPDATE documents SET media_type='application/octet-stream' WHERE id=:id"),
                {"id": descriptions[1]})
        if scenario == "missing":
            await set_reference(connection, 2, uuid4())
        if scenario == "shared":
            await set_reference(connection, 2, tracking_ids[0])
        if scenario in {"native_before_managed", "managed_fallback", "revision_before_file", "memory_before_file"}:
            if scenario == "revision_before_file":
                resource_id, content = (await connection.execute(text("""SELECT resource_id,content
                    FROM document_revisions WHERE document_id=:id ORDER BY revision DESC LIMIT 1"""),
                    {"id": descriptions[1]})).one()
                assert content == expected[1]
                pointer = UUID(resource_id)
                # The row-owned revision wins over unrelated stale disk bytes.
                write_resource(pointer, "<p>Stale legacy bytes.</p>", managed=False)
            elif legacy_memory_pointer is not None:
                pointer = legacy_memory_pointer
                write_resource(pointer, "<p>Stale legacy bytes.</p>", managed=False)
            else:
                pointer = uuid4()
                if scenario == "native_before_managed":
                    write_resource(pointer, expected[1], managed=False)
                    write_resource(pointer, "<p>Stale managed bytes.</p>", managed=True)
                else:
                    write_resource(pointer, expected[1], managed=True)
            await connection.execute(text("UPDATE documents SET content=NULL, resource_id=:pointer WHERE id=:id"),
                {"pointer": str(pointer), "id": descriptions[1]})
        before = await tracking_snapshot(connection)

    registry = DbAdminRegistry()
    register_dbadmin(registry)

    async def verify_rollback_and_repair():
        async with engine.begin() as connection:
            staged = list(await connection.scalars(text("SELECT description FROM goals ORDER BY id")))
            assert staged == [None, "<p>Different</p>" if scenario == "divergent" else None]
            assert await connection.scalar(text("SELECT count(*) FROM documents WHERE id=ANY(:ids) AND deleted_at IS NOT NULL"),
                {"ids": descriptions}) == 0
            assert await tracking_snapshot(connection) == before
            if scenario == "non_text":
                await connection.execute(text("UPDATE documents SET media_type='text/html' WHERE id=:id"),
                    {"id": descriptions[1]})
            if scenario in {"missing", "shared"}:
                await set_reference(connection, 2, descriptions[1])
            if scenario == "divergent":
                await connection.execute(text("UPDATE goals SET description=NULL WHERE id=:id"), {"id": UUID(int=2)})

    async def verify_content(*, contracted: bool):
        async with engine.connect() as connection:
            assert list(await connection.scalars(text("SELECT description FROM goals ORDER BY id"))) == expected
            assert await connection.scalar(text("SELECT count(*) FROM documents WHERE id=ANY(:ids) AND deleted_at IS NOT NULL"),
                {"ids": descriptions}) == 2
            assert await tracking_snapshot(connection) == before
            if contracted:
                assert await connection.scalar(text("SELECT count(*) FROM information_schema.columns WHERE table_name='goals' AND column_name='description_document_id'")) == 0
                assert await connection.scalar(text("SELECT is_nullable FROM information_schema.columns WHERE table_name='goals' AND column_name='description'")) == "NO"

    if not whole_upgrade:
        key = "app.goal.current_content"
        delta = SchemaTransitionSet(removed_columns=frozenset({"goals.description_document_id"}))
        await stage_actions(registry, delta)
        preparation, issues = await run_actions(registry, DbAdminPhase.BEFORE_EXPAND, SchemaTransitionSet())
        assert not issues and [(result.key, result.status) for result in preparation] == [
            ("app.goal.prepare_description_retirement", DbAdminActionStatus.APPLIED),
        ]
        phase = DbAdminPhase.AFTER_EXPAND
        if scenario in PARTIAL_FAILURES:
            failed, issues = await run_actions(registry, phase, SchemaTransitionSet())
            assert [(result.key, result.status) for result in failed] == [(key, DbAdminActionStatus.FAILED)]
            assert issues[0].fatal and PARTIAL_FAILURES[scenario] in issues[0].message
            await verify_rollback_and_repair()
        applied, issues = await run_actions(registry, phase, SchemaTransitionSet())
        assert not issues and [(result.key, result.status) for result in applied] == [(key, DbAdminActionStatus.APPLIED)]
        await verify_content(contracted=False)
        replay, issues = await run_actions(registry, phase, delta)
        assert not issues and [(result.key, result.status) for result in replay] == [(key, DbAdminActionStatus.ALREADY_SATISFIED)]
        await verify_content(contracted=False)
        return

    if scenario in PARTIAL_FAILURES:
        failed = await orchestrator.synchronize_database(target_registry=registry)
        assert failed.verdict is DbAdminVerdict.FATAL
        assert any(PARTIAL_FAILURES[scenario] in issue.message for issue in failed.issues), failed.issues
        await verify_rollback_and_repair()
    if scenario == "staged":
        released = False

        async def ready(*_args):
            return released

        async def prepare(*_args):
            pass

        registry.register_action(DbAdminAction(key="test.goal.defer_contract", phase=DbAdminPhase.AFTER_EXPAND,
            checksum="synthetic", predicate=lambda _: True, handler=prepare, postcondition=ready, required=False))
        staged = await orchestrator.synchronize_database(target_registry=registry)
        assert staged.exit_code == 1 and staged.verdict is DbAdminVerdict.DEGRADED
        assert any(result.key == "app.goal.current_content" and result.status is DbAdminActionStatus.APPLIED
            for result in staged.action_results)
        async with get_db_session() as db:
            tracking = await create_document(owner_agent_id=agent.id, title="Synthetic new tracking",
                content="<p>New staged progress.</p>", task_id=None)
            db.add(Goal(id=UUID(int=3), title="Synthetic staged creation", agent_id=agent.id,
                description="<p>New staged objective.</p>", tracking_document_id=tracking.id))
            await db.execute(text("UPDATE goals SET description='<p>Edited after transfer.</p>' WHERE id=:id"),
                             {"id": UUID(int=1)})
        expected = ["<p>Edited after transfer.</p>", expected[1], "<p>New staged objective.</p>"]
        released = True
    for _ in range(2):
        result = await orchestrator.synchronize_database(target_registry=registry)
        assert result.verdict is DbAdminVerdict.CONVERGED, result.issues
        await verify_content(contracted=True)
