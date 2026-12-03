"""Retiring summaries preserves their current value and content-only history."""

from datetime import UTC, datetime
from hashlib import sha256
import json
from uuid import uuid4

import pytest
from sqlalchemy import null, text
from sqlalchemy.exc import IntegrityError

from app.document import Document, DocumentRevision, document_service, resource_service
from app.document.schemas import DocumentUpdate, DocumentPayload
from app.document.summary_retirement import needed, preserve_current, complete, register
from app.share import ShareEffectiveAccess, ShareGrant
from core.database import get_db_session, run_postgres_command
from core.dbadmin import DbAdminAction, DbAdminActionStatus, DbAdminNativeAction, DbAdminRegistry, DbAdminVerdict, SchemaTransitionSet, orchestrator
from core.dbadmin.models import DbAdminActionRecord, DbAdminActionRevision
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel


KEY = "app.document.retire_summary_history"
CHECKSUM = "preserve-current-summary-before-retiring-history"
DELTA = SchemaTransitionSet(removed_tables=frozenset({"document_summary_revisions"}))


async def native(removed_tables=()):
    # All compiled-action runtimes use this command. Discovery, not the version
    # of the generic command, tells the domain whether its action is compiled.
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    output = await run_postgres_command(binary, "dbadmin-run-native-action", {
        "key": KEY, "phase": "before_expand", "delta": {"removed_tables": list(removed_tables)},
    })
    return json.loads(output)


async def create_legacy_table(db):
    await db.execute(text("""CREATE TABLE public.document_summary_revisions (
        id uuid PRIMARY KEY, document_id uuid, provider_code text, resource_id text, content text,
        metadata jsonb NOT NULL DEFAULT '{"synthetic": true}'::jsonb)"""))


async def archive(db):
    return await db.scalar(text("""SELECT jsonb_agg(snapshot ORDER BY identity)
        FROM galaris_migration.document_summary_history_sources"""))


async def canonical_snapshot(db):
    return await db.scalar(text("""SELECT jsonb_build_object(
        'documents', (SELECT jsonb_agg(to_jsonb(d)-'summary_content' ORDER BY id)
                      FROM documents d WHERE title LIKE 'Synthetic retirement %'),
        'content_revisions', (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.id) FROM document_revisions r
                              JOIN documents d ON d.id=r.document_id WHERE d.title LIKE 'Synthetic retirement %'),
        'policies', (SELECT jsonb_agg(to_jsonb(c) ORDER BY c.id) FROM share_configs c
                     JOIN documents d ON d.share_id=c.id WHERE d.title LIKE 'Synthetic retirement %'),
        'grants', (SELECT jsonb_agg(to_jsonb(g) ORDER BY g.id) FROM share_grants g
                   JOIN documents d ON d.share_id=g.share_id WHERE d.title LIKE 'Synthetic retirement %'),
        'effective_access', (SELECT jsonb_agg(to_jsonb(a) ORDER BY a.id) FROM share_effective_access a
                            JOIN documents d ON d.share_id=a.share_id WHERE d.title LIKE 'Synthetic retirement %'))"""))


def test_summary_retirement_keeps_legacy_route_only_when_compiled_group_is_absent(monkeypatch):
    registry = DbAdminRegistry()
    monkeypatch.setattr(registry, "native_action_keys", lambda _group: frozenset())
    register(registry)
    action, = registry.actions
    assert isinstance(action, DbAdminAction)
    assert (action.key, action.checksum, action.handler, action.postcondition) == (KEY, CHECKSUM, preserve_current, complete)


@pytest.mark.asyncio
@pytest.mark.parametrize("legacy_status", ["applied", "failed"])
async def test_compiled_retirement_preserves_content_and_policy_and_reuses_legacy_receipt(
    committed_database, monkeypatch, legacy_status,
):
    current_summary = "<p>Description synthétique — été\u00a0.</p>\r\n"
    async with committed_database.begin() as db:
        owner = UserModel(email="synthetic-summary-owner@example.test", hashed_password="unused", is_active=True)
        reader = UserModel(email="synthetic-summary-reader@example.test", hashed_password="unused", is_active=True)
        db.add_all([owner, reader])
        await db.flush()
        cases = {
            "current": ("native", null(), "native", current_summary, current_summary),
            "manual": ("native", "<p>Newer summary.</p>", "native", "<p>Older summary.</p>", "<p>Newer summary.</p>"),
            "external": ("external", null(), "native", "<p>Other provider.</p>", None),
            "other source": ("native", null(), "external", "<p>Other source.</p>", None),
        }
        await create_legacy_table(db)
        items = {}
        for label, (provider, summary, legacy_provider, legacy_content, _expected) in cases.items():
            content = "<p>Synthetic canonical HTML — café.</p>\r\n"
            item = Document(owner_user_id=owner.id, title=f"Synthetic retirement {label}", provider_code="native",
                resource_id=str(uuid4()), revision=2, content=content, content_hash=sha256(content.encode()).hexdigest(),
                summary_provider_code=provider, summary_resource_id=str(uuid4()), summary_content=summary,
                keywords=["synthetic"], metadata_={"retain": [1, False, None]}, visibility="shared")
            db.add(item)
            await db.flush()
            items[label] = item.id
            await db.execute(text("""INSERT INTO document_summary_revisions (id,document_id,provider_code,resource_id,content)
                VALUES (:id,:document,:provider,:pointer,:content)"""), {"id": uuid4(), "document": item.id,
                "provider": legacy_provider, "pointer": item.summary_resource_id, "content": legacy_content})
            db.add_all([
                DocumentRevision(document_id=item.id, revision=1, content="<p>Historical body — é.</p>\n", author_user_id=owner.id),
                ShareGrant(share_id=item.share_id, user_id=reader.id, can_write=False),
                ShareEffectiveAccess(share_id=item.share_id, user_id=reader.id, can_write=False),
            ])
        historical_pointer = str(uuid4())
        await db.execute(text("""INSERT INTO document_summary_revisions (id,document_id,provider_code,resource_id,content)
            VALUES (:id,:document,'native',:pointer,:content)"""), {"id": uuid4(), "document": items["current"],
            "pointer": historical_pointer, "content": "<p>Historical description — é.</p>\n"})
    async with committed_database() as db:
        expected_archive = await db.scalar(text("SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM document_summary_revisions r"))
        before = await canonical_snapshot(db)

    # A delta touching another table cannot archive or modify these sources.
    assert (await native(["synthetic_unrelated"]))["status"] == "skipped"
    async with committed_database() as db:
        assert await db.get(DbAdminActionRecord, KEY) is None
        assert await db.scalar(text("SELECT to_regclass('galaris_migration.document_summary_history_sources')")) is None

    reject = text("""ALTER TABLE documents ADD CONSTRAINT synthetic_reject_summary
        CHECK (summary_content IS DISTINCT FROM '<p>Description synthétique — été .</p>' || chr(13) || chr(10)) NOT VALID""")
    if legacy_status == "failed":
        async with committed_database.begin() as db:
            await db.execute(reject)
        with pytest.raises(IntegrityError, match="synthetic_reject_summary"):
            async with committed_database.begin() as db:
                await preserve_current(db, DELTA)
    else:
        async with committed_database.begin() as db:
            await preserve_current(db, DELTA)
            assert await complete(db, DELTA)
            assert await archive(db) == expected_archive
    # The current journal rejects compatibility handlers writing a compiled
    # action's receipt. Seed the prior runtime's persisted receipt shape after
    # exercising its Python handler, without impersonating a live old worker.
    previous_attempts = 3
    now = datetime.now(UTC)
    async with committed_database.begin() as db:
        db.add(DbAdminActionRecord(key=KEY, phase="before_expand", checksum=CHECKSUM, status=legacy_status,
            attempts=previous_attempts, started_at=now,
            finished_at=now if legacy_status == "applied" else None,
            last_error="Synthetic prior summary write failure" if legacy_status == "failed" else None))
        await db.flush()
        db.add(DbAdminActionRevision(action_key=KEY, checksum=CHECKSUM, required=True))
    if legacy_status == "failed":
        failed = await native(DELTA.removed_tables)
        assert failed["status"] == "failed" and "restore current inline Document summaries" in failed["message"]
        assert current_summary.strip() not in failed["message"]
        async with committed_database.begin() as db:
            assert await db.scalar(text("SELECT to_regclass('galaris_migration.document_summary_history_sources')")) is None
            assert await db.scalar(text("SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM document_summary_revisions r")) == expected_archive
            assert await canonical_snapshot(db) == before
            assert (await db.get(Document, items["current"])).summary_content is None
            await db.execute(text("ALTER TABLE documents DROP CONSTRAINT synthetic_reject_summary"))

    registry = DbAdminRegistry()
    register(registry)
    compiled, = registry.actions
    assert isinstance(compiled, DbAdminNativeAction)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _: None)
    result = await orchestrator.synchronize_database(target_registry=registry)
    assert result.verdict is DbAdminVerdict.CONVERGED, result.issues
    assert [(action.key, action.status) for action in result.action_results] == [(
        KEY, DbAdminActionStatus.APPLIED if legacy_status == "failed" else DbAdminActionStatus.ALREADY_SATISFIED,
    )]
    async with get_db_session() as db:
        assert await canonical_snapshot(db) == before
        for label, (_, _, _, _, expected_summary) in cases.items():
            assert (await db.get(Document, items[label])).summary_content == expected_summary
        assert await db.scalar(text("SELECT to_regclass('public.document_summary_revisions')")) is None
        assert await archive(db) == expected_archive
        receipt = await db.get(DbAdminActionRecord, KEY)
        assert receipt is not None and receipt.checksum == CHECKSUM
        assert receipt.attempts == previous_attempts + (2 if legacy_status == "failed" else 0)
        assert await db.scalar(text("""SELECT count(*) FROM dbadmin_action_revisions
            WHERE action_key=:key AND required"""), {"key": KEY}) == 1
        from app.document.inline_content import referenced_resources
        assert await referenced_resources("native", {historical_pointer}) == {historical_pointer}
    assert (await native())["status"] == "skipped"


@pytest.mark.asyncio
@pytest.mark.parametrize("damaged", ["archive", "source"])
async def test_compiled_retirement_blocks_contraction_of_changed_history(committed_database, monkeypatch, damaged):
    async with committed_database.begin() as db:
        await create_legacy_table(db)
        await db.execute(text("""INSERT INTO document_summary_revisions (id,provider_code,resource_id,content)
            VALUES (:id,'native',:pointer,'<p>Synthetic archived summary.</p>')"""), {"id": uuid4(), "pointer": str(uuid4())})
    assert (await native(DELTA.removed_tables))["status"] == "applied"
    async with committed_database.begin() as db:
        before = await archive(db)
        if damaged == "archive":
            await db.execute(text("UPDATE galaris_migration.document_summary_history_sources SET digest='synthetic-damage'"))
        else:
            await db.execute(text("UPDATE document_summary_revisions SET content='<p>Changed after archival.</p>'"))
        # A newly encountered row must not leave a partial update to the archive.
        await db.execute(text("""INSERT INTO document_summary_revisions (id,provider_code,resource_id,content)
            VALUES (:id,'native',:pointer,'<p>Newly encountered summary.</p>')"""), {"id": uuid4(), "pointer": str(uuid4())})

    registry = DbAdminRegistry()
    register(registry)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _: None)
    result = await orchestrator.synchronize_database(target_registry=registry)
    assert result.verdict is DbAdminVerdict.FATAL
    assert any(issue.fatal and issue.object_name == KEY and "retirement refused" in issue.message for issue in result.issues)
    async with committed_database() as db:
        assert await db.scalar(text("SELECT count(*) FROM document_summary_revisions")) == 2
        assert await archive(db) == before
        receipt = await db.get(DbAdminActionRecord, KEY)
        assert receipt is not None and receipt.status == "failed" and receipt.finished_at is not None


@pytest.mark.asyncio
async def test_summary_retirement_preserves_current_inline_content_and_replays(db, agents, memory_storage):
    pointer = str(uuid4())
    item = Document(owner_agent_id=agents[0].id, title="Synthetic history retirement",
        provider_code="native", resource_id=str(uuid4()), content="<p>Canonical source.</p>",
        content_hash=sha256(b"<p>Canonical source.</p>").hexdigest(),
        summary_provider_code="native", summary_resource_id=pointer,
        summary_content=null(), summary_size_bytes=29)
    db.add(item)
    await db.flush()
    await db.execute(text("CREATE TABLE document_summary_revisions (id uuid, provider_code text, resource_id text, content text)"))
    await db.execute(text("INSERT INTO document_summary_revisions VALUES (:id,'native',:pointer,'<p>Current description.</p>')"), {"id":uuid4(), "pointer":pointer})
    historical_pointer = str(uuid4())
    await db.execute(text("INSERT INTO document_summary_revisions VALUES (:id,'native',:pointer,'<p>Historical description — é.</p>')"), {"id":uuid4(), "pointer":historical_pointer})
    delta = SchemaTransitionSet(removed_tables=frozenset({"document_summary_revisions"}))
    assert needed(delta) and not needed(SchemaTransitionSet())
    assert not await complete(db, delta)
    await preserve_current(db, delta)
    await preserve_current(db, delta)
    assert await complete(db, delta)
    await db.refresh(item)
    assert item.summary_content == "<p>Current description.</p>"
    assert await db.scalar(text("SELECT count(*) FROM galaris_migration.document_summary_history_sources")) == 2
    await db.execute(text("DROP TABLE document_summary_revisions"))
    assert await complete(db, delta)
    assert await db.scalar(text("SELECT snapshot->>'content' FROM galaris_migration.document_summary_history_sources WHERE snapshot->>'resource_id'=:pointer"), {"pointer": historical_pointer}) == "<p>Historical description — é.</p>"
    from app.document.inline_content import referenced_resources
    assert historical_pointer in await referenced_resources("native", [historical_pointer])


@pytest.mark.asyncio
@pytest.mark.parametrize("damaged", ["archive", "source"])
async def test_summary_retirement_refuses_source_or_archive_corruption(db, damaged):
    await db.execute(text("CREATE TABLE document_summary_revisions (id uuid, provider_code text, resource_id text, content text)"))
    await db.execute(text("INSERT INTO document_summary_revisions VALUES (:id,'native',:pointer,'<p>Synthetic historical description.</p>')"), {"id":uuid4(), "pointer":str(uuid4())})
    delta = SchemaTransitionSet(removed_tables=frozenset({"document_summary_revisions"}))
    await preserve_current(db, delta)
    before = await db.scalar(text("SELECT snapshot FROM galaris_migration.document_summary_history_sources LIMIT 1"))
    if damaged == "archive":
        await db.execute(text("UPDATE galaris_migration.document_summary_history_sources SET digest='synthetic-damage'"))
    else:
        await db.execute(text("UPDATE document_summary_revisions SET content='<p>Later source change.</p>'"))
    assert not await complete(db, delta)
    with pytest.raises(RuntimeError, match="retirement refused"):
        await preserve_current(db, delta)
    assert await db.scalar(text("SELECT snapshot FROM galaris_migration.document_summary_history_sources LIMIT 1")) == before
    assert await db.scalar(text("SELECT to_regclass('public.document_summary_revisions')")) is not None


@pytest.mark.asyncio
async def test_metadata_edits_and_content_restore_keep_current_summary_and_keywords(db, agents, memory_storage):
    item = await document_service.create_document(owner_agent_id=agents[0].id, title="Synthetic content history",
        content="<p>First content.</p>", task_id=None)
    item = await resource_service.update_item(item.id, DocumentUpdate(payload=DocumentPayload(text="<p>Second content.</p>"),
        expected_revision=1), actor_agent_id=agents[0].id)
    await resource_service.update_summary(item.id, DocumentUpdate(payload=DocumentPayload(text="<p>Current description.</p>"),
        keywords=["current"], expected_lock_version=item.lock_version), actor_agent_id=agents[0].id)
    from app.document.summary_service import read_summary
    await resource_service.restore_document_content_revision(item.id, 1, expected_revision=2, actor_agent_id=agents[0].id)
    current = await read_summary(item.id, actor=agents[0].id)
    assert current.payload.text == "<p>Current description.</p>" and current.keywords == ["current"]
    assert "summary_document_revision" not in current.model_dump()
    assert "keywords" not in DocumentRevision.__table__.columns
    assert not (await db.scalar(text("SELECT to_regclass('public.document_summary_revisions')")))
