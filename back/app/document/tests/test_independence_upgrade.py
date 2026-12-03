"""The real DbAdmin/Atlas pipeline preserves a populated pre-separation schema."""
from hashlib import sha256
import json
from uuid import uuid4
import pytest
from sqlalchemy import select,text
from app.agent.models import Agent,Title
from app.document import Document,DocumentRevision,DocumentTag,DocumentTagAssignment,DocumentURL
from app.document.data.models import LegacyDataset, LegacyDatasetRevision
from app.document.dbadmin import register_historical_transfer
from app.memory.models import MemoryItem,MemoryRevision,MemoryURL
from app.share import ShareConfig,ShareGrant
from app.document.independence import backup, backup_complete, register_independence,transfer_complete
from core import settings
from core.database import run_postgres_command
from core.dbadmin import DbAdminAction, DbAdminNativeAction, DbAdminReconciler,DbAdminRegistry,DbAdminVerdict,SchemaTransitionSet,orchestrator
from core.dbadmin.models import DbAdminActionRecord
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel


PRESERVE = "app.document.independence_preserve"
NULLABLE = "app.document.independence_memory_policy_nullable"
PRESERVE_CHECKSUM = "autonomous-document-resources-and-owned-shared-summaries-v1"
NULLABLE_CHECKSUM = "verified-archive-nullable-retired-memory-policy-columns-v1"
SPLIT = "app.memory.document_split"
SPLIT_CHECKSUM = "autonomous-documents-preserve-historical-split-obligations-v1"
SPLIT_BACKUP = "app.memory.document_split_backup"
SPLIT_REMOVAL = {"removed_columns": ["memory_items.filename"]}
RETIRE = "app.document.independence_retire_policies"
TRANSFER = "app.document.independence_transfer"
REMOVAL = {"removed_columns": ["memory_items.share_id", "memory_items.share_kind"]}


async def native_action(key, delta, *, phase="before_expand"):
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    output = await run_postgres_command(binary, "dbadmin-run-native-action", {
        "key": key, "phase": phase, "delta": delta,
    }, timeout=20)
    return json.loads(output)


async def required_policy_columns(session):
    return (await session.scalars(text("""SELECT column_name FROM information_schema.columns
        WHERE table_schema='public' AND table_name='memory_items' AND column_name IN ('share_id','share_kind')
        AND is_nullable='NO' ORDER BY column_name"""))).all()


def digest(body: str) -> str:
    return sha256(body.encode()).hexdigest()


async def old_schema(session):
    manager=UserModel(email="synthetic-document-upgrade-owner@example.test",hashed_password="unused",is_active=True)
    recipient=UserModel(email="synthetic-document-upgrade-reader@example.test",hashed_password="unused",is_active=True)
    title=Title(label="Synthetic document migration",gender="X")
    owner=Agent(user=manager,title=title,code="synthetic-document-migration-owner",first_name="Synthetic",last_name="Owner",agent_driver="internal")
    reader=Agent(user=recipient,title=title,code="synthetic-document-migration-reader",first_name="Synthetic",last_name="Reader",agent_driver="internal")
    session.add_all([owner,reader]);await session.flush()
    identity,folder_node,private_id=uuid4(),uuid4(),uuid4()
    content,summary="<p>Preserved source body.</p>","<p>Preserved shared abstract.</p>"
    body_pointer,summary_pointer=str(uuid4()),str(uuid4())
    document=Document(id=identity,owner_agent_id=owner.id,title="Synthetic durable document",document_format="html",provider_code="native",resource_id=body_pointer,content=content,revision=2,content_hash=digest(content),size_bytes=len(content),keywords=["retained"],metadata_={"synthetic":True},content_type="text",media_type="text/html",content_profile_version=1)
    folder=DocumentTag(user_id=manager.id,name="Synthetic retained folder",position=1)
    session.add_all([document,folder]);await session.flush()
    node=MemoryItem(id=identity,node_kind="document",owner_agent_id=owner.id,memory_provider_code="native",memory_resource_id=summary_pointer,memory_content=summary,memory_content_hash=digest(summary),memory_size_bytes=len(summary),memory_revision=3,memory_content_type="text",memory_media_type="text/html",memory_content_profile_version=1,search_title=document.title,search_text="Preserved source body. Preserved shared abstract.",keywords=["retained"],metadata_={"synthetic":True},summary_document_revision=2)
    folder_memory=MemoryItem(id=folder_node,node_kind="folder",owner_user_id=manager.id,memory_provider_code="native",memory_resource_id=str(uuid4()),memory_content="",memory_content_hash=digest(""),memory_size_bytes=0,memory_content_type="text",memory_media_type="text/html",memory_content_profile_version=1,search_title=folder.name,search_text="",source_managed=True,managed_source_kind="folder",managed_source_ref=str(folder.id),memory_read_only=True,deletion_protected=True)
    personal=MemoryItem(id=private_id,node_kind="memory",owner_agent_id=owner.id,memory_provider_code="native",memory_resource_id=str(uuid4()),memory_content="<p>Private synthetic memory.</p>",memory_content_hash=digest("<p>Private synthetic memory.</p>"),memory_size_bytes=32,memory_content_type="text",memory_media_type="text/html",memory_content_profile_version=1,search_title="Private synthetic memory",search_text="Private synthetic memory")
    session.add_all([node,folder_memory,personal]);await session.flush()
    location=MemoryURL(memory_node_id=identity,url="https://example.test/synthetic-source")
    session.add(location);await session.flush()
    folder.memory_item_id=folder_node
    session.add(DocumentTagAssignment(tag_id=folder.id,document_id=identity,position=1))
    session.add(ShareGrant(share_id=document.share_id,agent_id=reader.id,can_write=False))
    session.add(ShareGrant(share_id=folder.share_id,agent_id=reader.id,can_write=True))
    revisions=[]
    for version in (1,2):
        rev_id=uuid4();revisions.append(rev_id)
        body=f"<p>Preserved source version {version}.</p>"
        pointer=str(uuid4())
        common=dict(id=rev_id,revision=version,provider_code="native",resource_id=pointer,content=body,content_hash=digest(body),content_type="text",media_type="text/html",content_profile_version=1,title=document.title,keywords=["retained"],metadata_={"synthetic":True},author_agent_id=owner.id,document_content_version=True)
        session.add(DocumentRevision(document_id=identity,**{k:v for k,v in common.items() if k != "keywords"}))
        session.add(MemoryRevision(item_id=identity,**common))
    summary_revision=uuid4()
    await session.execute(text("""CREATE TABLE memory_summary_revisions (
        id uuid PRIMARY KEY, item_id uuid, revision integer, provider_code text,
        resource_id text, content text, content_hash text, source_document_revision integer,
        keywords jsonb, author_agent_id integer)"""))
    await session.execute(text("""INSERT INTO memory_summary_revisions VALUES
        (:id,:document,3,'native',:pointer,:content,:hash,2,'["retained"]'::jsonb,:author)"""),
        {"id":summary_revision,"document":identity,"pointer":summary_pointer,"content":summary,
         "hash":digest(summary),"author":reader.id})
    await session.commit()
    expected={"id":identity,"owner":owner.id,"reader":reader.id,"folder":folder.id,"folder_node":folder_node,"private":private_id,"content":content,"summary":summary,"body_pointer":body_pointer,"summary_pointer":summary_pointer,"revisions":revisions,"summary_revision":summary_revision,"document_policy":document.share_id,"folder_policy":folder.share_id,"url":location.id}
    # Recreate only the source representation. All data is synthetic, in this test's
    # committed PostgreSQL database; no development schema or data is touched.
    await session.execute(text("DROP TABLE IF EXISTS galaris_migration.document_independence_rows,galaris_migration.document_independence_manifest"))
    # This represents an installation that never completed the transfer. Keep
    # the fixture's migration receipt consistent with its pre-transfer archive.
    await session.execute(text("DELETE FROM public.dbadmin_actions WHERE key=:key"), {"key": TRANSFER})
    await session.execute(text("ALTER TABLE memory_items ADD COLUMN share_id uuid, ADD COLUMN share_kind varchar(30)"))
    await session.execute(text("ALTER TABLE documents ADD COLUMN memory_item_id uuid"))
    await session.execute(text("UPDATE documents SET memory_item_id=id"))
    await session.execute(text("SET CONSTRAINTS ALL IMMEDIATE"))
    await session.execute(text("ALTER TABLE documents ALTER COLUMN memory_item_id SET NOT NULL"))
    await session.execute(text("ALTER TABLE share_configs DROP CONSTRAINT ck_share_configs_kind"))
    personal_policy=ShareConfig(resource_kind="memory",global_access=0,group_access=0)
    session.add(personal_policy);await session.flush()
    expected["personal_policy"] = personal_policy.id
    for node_id,policy,kind in ((identity,document.share_id,"document"),(folder_node,folder.share_id,"memory"),(private_id,personal_policy.id,"memory")):
        await session.execute(text("UPDATE memory_items SET share_id=:policy,share_kind=:kind WHERE id=:id"),{"policy":policy,"kind":kind,"id":node_id})
    await session.execute(text("ALTER TABLE memory_items ALTER COLUMN share_id SET NOT NULL, ALTER COLUMN share_kind SET NOT NULL"))
    from app.connection import Connection
    from app.messenger import Message
    from app.services import ServiceModel
    tool = ServiceModel(code="synthetic-upgrade-mail", label="Synthetic upgrade Mail",
        messenger_config={"service": "mail"}, connection_schema={})
    session.add(tool)
    await session.flush()
    connection = Connection(agent_id=owner.id, service_id=tool.id, active=True)
    session.add(connection)
    await session.flush()
    message = Message(connection_id=connection.id, service_id=tool.id, platform="mail",
        user_id="synthetic-sender@example.org", remote_message_id="synthetic-upgrade-message",
        direction="inbound", text="Entirely synthetic upgrade input",
        metadata_={"sender_display_name": "Synthetic upgrade sender"})
    session.add(message)
    await session.flush()
    expected["message"] = message.id
    await session.execute(text("ALTER TABLE document_tags DROP COLUMN share_id CASCADE, DROP COLUMN share_kind CASCADE, DROP COLUMN lock_version"))
    await session.execute(text("UPDATE share_configs SET resource_kind='memory' WHERE id=:policy"),{"policy":folder.share_id})
    await session.execute(text("ALTER TABLE memory_items ADD UNIQUE(id,share_id)"))
    # The retired ShareReference also checked the policy kind at commit. Its
    # trigger events must be drained after backup normalizes both sides, before
    # the nullable-policy action can alter memory_items in that transaction.
    await session.execute(text("ALTER TABLE memory_items ADD CONSTRAINT fk_memory_items_share_kind FOREIGN KEY(share_id,share_kind) REFERENCES share_configs(id,resource_kind) DEFERRABLE INITIALLY DEFERRED"))
    await session.execute(text("ALTER TABLE documents ADD CONSTRAINT synthetic_legacy_document_identity FOREIGN KEY(memory_item_id,share_id) REFERENCES memory_items(id,share_id) DEFERRABLE INITIALLY DEFERRED"))
    legacy_columns={"id","document_id","revision"}
    for column in DocumentRevision.__table__.columns:
        if column.name not in legacy_columns:
            await session.execute(text(f'ALTER TABLE document_revisions DROP COLUMN "{column.name}" CASCADE'))
    await session.execute(text("ALTER TABLE document_revisions ADD CONSTRAINT synthetic_legacy_revision_resource FOREIGN KEY(id) REFERENCES memory_revisions(id) ON DELETE CASCADE"))
    moved=("format_version","owner_agent_id","owner_user_id","lock_version","keywords","metadata","deletion_protected","valid_from","valid_until","temporal","last_accessed_at","access_count","search_text","summary_provider_code","summary_resource_id","summary_content","summary_content_hash","summary_size_bytes")
    # The generated search column depends on the fields that used to live in Memory.
    await session.execute(text("ALTER TABLE documents DROP COLUMN search_vector"))
    for column in moved:
        await session.execute(text(f'ALTER TABLE documents DROP COLUMN "{column}" CASCADE'))
    await session.execute(text("ALTER TABLE documents ADD COLUMN summary_document_revision integer DEFAULT 2"))
    for column in ("storage_kind", "file_id", "creation_key", "creation_fingerprint", "summary_media_type"):
        await session.execute(text(f'ALTER TABLE documents DROP COLUMN "{column}" CASCADE'))
    await session.commit()
    return expected


def test_independence_compiles_the_full_action_chain_and_preserves_older_catalogues(monkeypatch):
    current = DbAdminRegistry()
    register_independence(current)
    assert {item.key for item in current.actions if isinstance(item, DbAdminNativeAction)} == {
        PRESERVE, NULLABLE, TRANSFER, RETIRE,
    }
    assert all(isinstance(item, DbAdminNativeAction) for item in current.actions)
    register_historical_transfer(current)
    assert isinstance(next(item for item in current.actions if item.key == SPLIT), DbAdminNativeAction)
    old = DbAdminRegistry()
    monkeypatch.setattr(old, "native_action_keys", lambda _group: frozenset())
    register_independence(old)
    assert len(old.actions) == 4 and all(isinstance(item, DbAdminAction) for item in old.actions)
    register_historical_transfer(old)
    alias = next(item for item in old.actions if item.key == SPLIT)
    assert isinstance(alias, DbAdminAction) and alias.postcondition is transfer_complete
    assert alias.checksum == SPLIT_CHECKSUM
    assert not alias.predicate(SchemaTransitionSet(added_tables=frozenset({"unrelated"})))


@pytest.mark.asyncio
async def test_historical_split_archive_preserves_documents_grants_and_all_native_pointers(committed_database, monkeypatch):
    from app.document.interface import archived_resources

    async with committed_database() as db:
        old = await old_schema(db)
    attachment, retained_attachment = str(uuid4()), str(uuid4())
    pointers = {old["body_pointer"], old["summary_pointer"], attachment, retained_attachment}
    async with committed_database.begin() as db:
        # The production archive appears during installation now. This fixture
        # instead represents the first archive of a populated old release.
        await db.execute(text("DROP TABLE IF EXISTS galaris_migration.memory_document_split_rows,"
                              "galaris_migration.memory_document_split_manifest"))
        await db.execute(text("DELETE FROM dbadmin_actions WHERE key = :key"), {"key": SPLIT_BACKUP})
        await db.execute(text("ALTER TABLE memory_items ADD COLUMN filename varchar(500)"))
        await db.execute(text("UPDATE memory_items SET filename = :name,"
                              " metadata = metadata || CAST(:extra AS jsonb) WHERE id = :id"), {
            "id": old["id"], "name": "Synthetic original.txt",
            "extra": json.dumps({"document_attachments": [{"id": attachment}],
                                 "retained_document_attachments": [{"id": retained_attachment}]}),
        })
        for table in ("memory_item_grants", "document_user_grants", "document_team_grants"):
            await db.execute(text(f"CREATE TABLE public.{table} (id integer PRIMARY KEY,item_id uuid,can_write boolean)"))
            await db.execute(text(f"INSERT INTO public.{table} VALUES (7,:id,false)"), {"id": old["id"]})
    assert (await native_action(SPLIT_BACKUP, {"removed_columns": ["documents.filename"]}))["status"] == "skipped"
    async with committed_database.begin() as blocker:
        await blocker.execute(text("LOCK TABLE public.document_revisions IN ROW EXCLUSIVE MODE"))
        with monkeypatch.context() as scoped:
            scoped.setattr(settings, "DB_LOCK_TIMEOUT_MS", 200)
            failed = await native_action(SPLIT_BACKUP, SPLIT_REMOVAL)
    assert failed["status"] == "failed" and "lock a historical Document source: SQLSTATE 55P03" in failed["message"]
    async with committed_database() as db:
        assert await db.scalar(text("SELECT to_regclass('galaris_migration.memory_document_split_rows') IS NULL"))
        assert await db.scalar(text("SELECT to_regclass('galaris_migration.memory_document_split_manifest') IS NULL"))
        assert await db.scalar(text("SELECT filename FROM public.memory_items WHERE id=:id"),
                               {"id": old["id"]}) == "Synthetic original.txt"

    # Resume the same durable obligation even when the caller provides no new delta.
    assert (await native_action(SPLIT_BACKUP, {}))["status"] == "applied"
    row_digest = text("""
        SELECT digest,xmin::text FROM galaris_migration.memory_document_split_rows
        WHERE table_name='memory_items' AND row_key=:id
    """)
    async with committed_database.begin() as db:
        snapshot = await db.scalar(text("""
            SELECT snapshot FROM galaris_migration.memory_document_split_rows
            WHERE table_name='memory_items' AND row_key=:id
        """), {"id": str(old["id"])})
        assert snapshot["content"] == old["summary"] and snapshot["filename"] == "Synthetic original.txt"
        counts = await db.scalar(text("SELECT row_counts FROM galaris_migration.memory_document_split_manifest"))
        assert counts["document_revisions"] == counts["memory_revisions"] == len(old["revisions"])
        assert counts["memory_summary_revisions"] == 1
        grants = (await db.execute(text("""
            SELECT table_name,row_key,(snapshot->>'can_write')::boolean
            FROM galaris_migration.memory_document_split_rows WHERE table_name LIKE '%_grants' ORDER BY table_name
        """))).all()
        assert grants == [(table, "7", False) for table in (
            "document_team_grants", "document_user_grants", "memory_item_grants",
        )]
        assert await archived_resources(db, "native", list(pointers) + [str(uuid4())]) == pointers
        immutable = (await db.execute(row_digest, {"id": str(old["id"])})).one()
        await db.execute(text("UPDATE memory_items SET filename='Synthetic later name' WHERE id=:id"),
                         {"id": old["id"]})
    assert (await native_action(SPLIT_BACKUP, SPLIT_REMOVAL))["status"] == "already_satisfied"
    async with committed_database.begin() as db:
        assert (await db.execute(row_digest, {"id": str(old["id"])})).one() == immutable
        await db.execute(text("""
            UPDATE galaris_migration.memory_document_split_rows SET digest=repeat('0',64)
            WHERE table_name='memory_items' AND row_key=:id
        """), {"id": str(old["id"])})
    rejected = await native_action(SPLIT_BACKUP, SPLIT_REMOVAL)
    assert rejected["status"] == "failed" and "original archive preserved" in rejected["message"]
    async with committed_database.begin() as db:
        assert (await db.execute(row_digest, {"id": str(old["id"])})).one()[0] == "0" * 64
        await db.execute(text("""
            UPDATE galaris_migration.memory_document_split_rows SET digest=:digest
            WHERE table_name='memory_items' AND row_key=:id
        """), {"digest": immutable[0], "id": str(old["id"])})
        await db.execute(text("""
            DELETE FROM galaris_migration.memory_document_split_rows
            WHERE table_name='resource_references' AND row_key=:pointer
        """), {"pointer": f"native:{retained_attachment}"})
    rejected = await native_action(SPLIT_BACKUP, {})
    assert rejected["status"] == "failed" and "original archive preserved" in rejected["message"]
    async with committed_database.begin() as db:
        assert await archived_resources(db, "native", list(pointers)) == pointers - {retained_attachment}
        await db.execute(text("DROP TABLE galaris_migration.memory_document_split_rows,"
                              "galaris_migration.memory_document_split_manifest"))
    assert (await native_action(SPLIT_BACKUP, {}))["status"] == "failed"
    async with committed_database() as db:
        assert await db.scalar(text("SELECT to_regclass('galaris_migration.memory_document_split_manifest') IS NULL"))


@pytest.mark.asyncio
async def test_nullable_preparation_rolls_back_archive_and_fk_normalization_when_ddl_is_locked(committed_database, monkeypatch):
    async with committed_database() as db:
        old = await old_schema(db)
    monkeypatch.setattr(settings, "DB_LOCK_TIMEOUT_MS", 250)
    async with committed_database.begin() as blocker:
        # Permit capture (SHARE) and both key updates, but not ALTER TABLE's
        # ACCESS EXCLUSIVE. The wait must occur after all earlier effects.
        await blocker.execute(text("LOCK TABLE public.memory_items IN ACCESS SHARE MODE"))
        failed = await native_action(NULLABLE, REMOVAL)
    assert failed["status"] == "failed" and "relax legacy Memory policy column: SQLSTATE 55P03" in failed["message"]
    async with committed_database() as db:
        assert await required_policy_columns(db) == ["share_id", "share_kind"]
        assert await db.scalar(text("SELECT to_regclass('galaris_migration.document_independence_manifest')")) is None
        assert await db.scalar(text("SELECT to_regclass('galaris_migration.document_independence_rows')")) is None
        assert await db.scalar(text("SELECT share_kind FROM public.memory_items WHERE id=:id"), {"id": old["private"]}) == "memory"
        assert await db.scalar(text("SELECT resource_kind FROM public.share_configs WHERE id=:id"), {"id": old["folder_policy"]}) == "memory"
        receipt = await db.get(DbAdminActionRecord, NULLABLE)
        assert receipt is not None and receipt.status == "failed" and receipt.checksum == NULLABLE_CHECKSUM

    # Retry the unfinished receipt even without a new delta. Both sides of the
    # deferred FK are normalized and its events drained before the DDL.
    assert (await native_action(NULLABLE, {}))["status"] == "applied"
    assert (await native_action(PRESERVE, REMOVAL))["status"] == "already_satisfied"
    async with committed_database() as db:
        assert not await required_policy_columns(db)
        assert await backup_complete(db, SchemaTransitionSet())
        assert await db.scalar(text("SELECT share_kind FROM public.memory_items WHERE id=:id"), {"id": old["private"]}) == "document"
        assert await db.scalar(text("SELECT resource_kind FROM public.share_configs WHERE id=:id"), {"id": old["folder_policy"]}) == "document"
        assert await db.scalar(text("""SELECT snapshot->>'resource_kind' FROM galaris_migration.document_independence_rows
            WHERE source='share_configs' AND identity=:id"""), {"id": old["folder_policy"]}) == "memory"
        assert not await db.scalar(text("SELECT transferred FROM galaris_migration.document_independence_manifest"))


@pytest.mark.asyncio
async def test_native_independence_archive_matches_legacy_and_refuses_digest_and_count_damage(committed_database):
    async with committed_database() as db:
        old = await old_schema(db)
    edited, ignored = uuid4(), uuid4()
    async with committed_database.begin() as db:
        await db.execute(text("""CREATE TABLE public.memory_item_grants (
            id integer PRIMARY KEY,item_id uuid,agent_id integer,can_write boolean)"""))
        await db.execute(text("INSERT INTO public.memory_item_grants VALUES(7,:id,:agent,false)"),
            {"id": old["id"], "agent": old["reader"]})
        await db.execute(text("""INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key)
            VALUES(:kept,'goal_folder_reconcile','synthetic-kept'),(:excluded,'unrelated','synthetic-excluded')"""),
            {"kept": edited, "excluded": ignored})
        await db.execute(text("ALTER TABLE public.dataset_revisions ADD COLUMN source_revision_id uuid"))
        dataset = LegacyDataset(owner_agent_id=old["owner"], title="Synthetic historical Dataset", content="{}")
        db.add(dataset)
        await db.flush()
        revision = LegacyDatasetRevision(dataset_id=dataset.id, revision=1, content="{}")
        db.add(revision)
        await db.flush()
        provenance = revision.id
        await db.execute(text("UPDATE public.dataset_revisions SET source_revision_id=:src WHERE id=:id"),
            {"src": old["revisions"][0], "id": provenance})

    async def evidence(db):
        rows = (await db.execute(text("""SELECT source,identity,snapshot,digest
            FROM galaris_migration.document_independence_rows ORDER BY source,identity"""))).all()
        manifest = (await db.execute(text("""SELECT backed_up,transferred,counts
            FROM galaris_migration.document_independence_manifest"""))).one()
        return rows, manifest

    async with committed_database() as db:
        await backup(db, SchemaTransitionSet())
        reference = await evidence(db)
        await db.rollback()
    assert (await native_action(PRESERVE, REMOVAL))["status"] == "applied"
    async with committed_database.begin() as db:
        assert await evidence(db) == reference
        assert await required_policy_columns(db) == ["share_id", "share_kind"]
        rows = {(row.source, row.identity): row.snapshot for row in reference[0]}
        grant_id = await db.scalar(text("SELECT md5('memory_item_grants:7')::uuid"))
        assert rows["memory_item_grants", grant_id]["id"] == 7
        assert rows["dataset_revision_origins", provenance] == {"source_revision_id": str(old["revisions"][0])}
        assert ("memory_automation_jobs", edited) in rows and ("memory_automation_jobs", ignored) not in rows
        receipt = await db.get(DbAdminActionRecord, PRESERVE)
        assert receipt is not None and receipt.status == "applied" and receipt.checksum == PRESERVE_CHECKSUM
        digest = next(row.digest for row in reference[0] if row.source == "memory_items" and row.identity == old["id"])
        await db.execute(text("""UPDATE galaris_migration.document_independence_rows SET digest='synthetic-damage'
            WHERE source='memory_items' AND identity=:id"""), {"id": old["id"]})

    rejected = await native_action(NULLABLE, REMOVAL)
    assert rejected["status"] == "failed" and "archive integrity" in rejected["message"]
    async with committed_database.begin() as db:
        assert await required_policy_columns(db) == ["share_id", "share_kind"]
        await db.execute(text("""UPDATE galaris_migration.document_independence_rows SET digest=:digest
            WHERE source='memory_items' AND identity=:id"""), {"digest": digest, "id": old["id"]})
        await db.execute(text("""UPDATE galaris_migration.document_independence_manifest SET counts=
            jsonb_set(counts,'{memory_items}',to_jsonb((counts->>'memory_items')::bigint+1))"""))
    rejected = await native_action(PRESERVE, REMOVAL)
    assert rejected["status"] == "failed" and "archive integrity" in rejected["message"]
    assert (await native_action(NULLABLE, {}))["status"] == "failed"
    async with committed_database() as db:
        assert await required_policy_columns(db) == ["share_id", "share_kind"]
        rows, manifest = await evidence(db)
        assert rows == reference[0]
        assert manifest.counts["memory_items"] == reference[1].counts["memory_items"] + 1
        assert not manifest.transferred


@pytest.mark.asyncio
@pytest.mark.parametrize("interrupted",[False,True,"nullable-policy","reconciler","retire","source-edit"])
async def test_real_upgrade_preserves_current_summary_content_history_policies_and_replay(committed_database,monkeypatch,interrupted):
    # The fixture already routes the Python session and the native Atlas
    # process to the same committed, isolated database.
    monkeypatch.setattr(orchestrator,"_load_contributions",lambda registry:None)
    async with committed_database() as session:
        expected=await old_schema(session)
    historical_job, late_job = uuid4(), uuid4()
    recent_source, usage = uuid4(), uuid4()
    new_companion, new_policy = uuid4(), uuid4()
    if interrupted == "retire":
        async with committed_database.begin() as session:
            await session.execute(text("""
                INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key,status,locked_at)
                VALUES (:id,'goal_folder_reconcile','synthetic-historical-folder-job','running',now())
            """), {"id": historical_job})
            await session.execute(text("""
                INSERT INTO public.memory_usages(id,item_id,agent_id,access_kind)
                VALUES (:id,:document,:agent,'synthetic-migration')
            """), {"id": usage, "document": expected["id"], "agent": expected["owner"]})
    if interrupted == "source-edit":
        async with committed_database.begin() as session:
            await session.execute(text("""
                CREATE TABLE public.memory_item_grants (
                    id integer PRIMARY KEY,item_id uuid,agent_id integer,can_write boolean
                )
            """))
            await session.execute(text("""
                INSERT INTO public.memory_item_grants VALUES(7,:document,:agent,true)
            """), {"document": expected["id"], "agent": expected["reader"]})
    registry=DbAdminRegistry();register_independence(registry)
    register_historical_transfer(registry)
    from app.document.unification import register as register_typed_documents
    register_typed_documents(registry)
    from app.messenger.dbadmin import _reconcile_contacts
    registry.register_reconciler(DbAdminReconciler(key="synthetic.upgrade_contacts", handler=_reconcile_contacts))
    if interrupted == "nullable-policy":
        with monkeypatch.context() as scoped:
            scoped.setattr(settings, "DB_LOCK_TIMEOUT_MS", 250)
            async with committed_database.begin() as blocker:
                await blocker.execute(text("LOCK TABLE public.memory_items IN ACCESS SHARE MODE"))
                stopped = await orchestrator.synchronize_database(target_registry=registry)
        assert stopped.verdict is DbAdminVerdict.FATAL
        assert any(issue.object_name == NULLABLE and "SQLSTATE 55P03" in issue.message for issue in stopped.issues)
        async with committed_database() as session:
            assert await required_policy_columns(session) == ["share_id", "share_kind"]
            assert await session.scalar(text("SELECT resource_id FROM memory_items WHERE id=:id"), {"id": expected["id"]}) == expected["summary_pointer"]
    elif interrupted is True:
        assert (await native_action(PRESERVE, REMOVAL))["status"] == "applied"
        async with committed_database.begin() as session:
            await session.merge(DbAdminActionRecord(key=SPLIT, phase="after_expand", status="failed",
                checksum="documents-from-verified-immutable-archive-v1", last_error="Synthetic prior transfer failure"))
            await session.execute(text("""
                CREATE FUNCTION galaris_migration.synthetic_fail_document_transfer() RETURNS trigger LANGUAGE plpgsql
                AS $$ BEGIN RAISE EXCEPTION 'synthetic final transfer failure' USING ERRCODE='23514'; END; $$
            """))
            await session.execute(text("""
                CREATE TRIGGER synthetic_fail_document_transfer BEFORE UPDATE OF transferred
                ON galaris_migration.document_independence_manifest FOR EACH ROW WHEN(NEW.transferred)
                EXECUTE FUNCTION galaris_migration.synthetic_fail_document_transfer()
            """))
        result=await orchestrator.synchronize_database(target_registry=registry)
        assert result.verdict is DbAdminVerdict.FATAL
        assert any(issue.object_name == TRANSFER and "record the verified Document transfer: SQLSTATE 23514" in issue.message
                   for issue in result.issues)
        assert any(issue.object_name == SPLIT and issue.fatal and "canonical Document transfer must complete" in issue.message
                   for issue in result.issues)
        async with committed_database.begin() as session:
            assert await session.scalar(text("SELECT EXISTS(SELECT 1 FROM information_schema.columns WHERE table_name='memory_items' AND column_name='share_id')"))
            assert await session.scalar(text("SELECT resource_id FROM memory_items WHERE id=:id"),{"id":expected["id"]})==expected["summary_pointer"]
            assert not await session.scalar(text("SELECT transferred FROM galaris_migration.document_independence_manifest"))
            receipt = await session.get(DbAdminActionRecord, SPLIT)
            assert receipt is not None and receipt.status == "failed" and receipt.checksum == SPLIT_CHECKSUM
            assert await session.scalar(text("SELECT id FROM document_urls WHERE id=:id"), {"id": expected["url"]}) is None
            await session.execute(text("""
                DROP TRIGGER synthetic_fail_document_transfer ON galaris_migration.document_independence_manifest
            """))
            await session.execute(text("DROP FUNCTION galaris_migration.synthetic_fail_document_transfer()"))
    elif interrupted == "source-edit":
        assert (await native_action(PRESERVE, REMOVAL))["status"] == "applied"
        async with committed_database.begin() as session:
            grant = (await session.execute(text("""
                SELECT id FROM share_grants WHERE share_id=:policy AND agent_id=:agent
            """), {"policy": expected["document_policy"], "agent": expected["reader"]})).scalar_one()
            await session.execute(text("UPDATE memory_items SET lock_version=lock_version+1 WHERE id=:id"),
                                  {"id": expected["id"]})
        refused = await orchestrator.synchronize_database(target_registry=registry)
        assert refused.verdict is DbAdminVerdict.FATAL
        assert any(issue.object_name == TRANSFER and "source changed after preservation" in issue.message
                   for issue in refused.issues)
        async with committed_database.begin() as session:
            assert await session.scalar(text("SELECT resource_id FROM memory_items WHERE id=:id"),
                                        {"id": expected["id"]}) == expected["summary_pointer"]
            await session.execute(text("""
                UPDATE memory_items SET lock_version=lock_version-1 WHERE id=:id
            """), {"id": expected["id"]})
            await session.execute(text("DELETE FROM share_grants WHERE id=:id"), {"id": grant})
            await session.execute(text("UPDATE share_configs SET revision=revision+1 WHERE id=:id"),
                                  {"id": expected["document_policy"]})
        revoked = await orchestrator.synchronize_database(target_registry=registry)
        assert revoked.verdict is DbAdminVerdict.FATAL
        assert any(issue.object_name == TRANSFER and "previous permissions were not reinstalled" in issue.message
                   for issue in revoked.issues)
        async with committed_database.begin() as session:
            assert await session.scalar(text("SELECT id FROM share_grants WHERE id=:id"), {"id": grant}) is None
            assert not await session.scalar(text("SELECT transferred FROM galaris_migration.document_independence_manifest"))
            # Clear the deliberately injected fixture edit without changing
            # the immutable archive, then resume the same obligation.
            await session.execute(text("UPDATE share_configs SET revision=revision-1 WHERE id=:id"),
                                  {"id": expected["document_policy"]})
            await session.execute(text("""
                INSERT INTO share_grants(id,share_id,agent_id,can_write) VALUES(:id,:policy,:agent,false)
            """), {"id": grant, "policy": expected["document_policy"], "agent": expected["reader"]})
            await session.execute(text("INSERT INTO share_configs(id,resource_kind) VALUES(:id,'document')"),
                                  {"id": new_policy})
            await session.execute(text("""
                INSERT INTO memory_items(id,owner_agent_id,node_kind,title,search_text,resource_id,content_hash,
                                         size_bytes,lock_version,share_id,share_kind)
                VALUES(:id,:owner,'document','Synthetic later Document','','',:digest,0,17,:policy,'document')
            """), {"id": new_companion, "owner": expected["owner"], "digest": digest(""), "policy": new_policy})
            await session.execute(text("""
                INSERT INTO documents(id,memory_item_id,owner_agent_id,title,provider_code,resource_id,content_hash,
                                      share_id,share_kind)
                VALUES(:id,:id,:owner,'Synthetic later Document','native','',:digest,:policy,'document')
            """), {"id": new_companion, "owner": expected["owner"], "digest": digest(""), "policy": new_policy})
    elif interrupted == "reconciler":
        previous_registry = DbAdminRegistry()
        for action in registry.actions:
            if action.key != "app.document.independence_memory_policy_nullable":
                previous_registry.register_action(action)
        previous_registry.register_reconciler(DbAdminReconciler(
            key="synthetic.upgrade_contacts", handler=_reconcile_contacts))
        result = await orchestrator.synchronize_database(target_registry=previous_registry)
        assert result.verdict is DbAdminVerdict.FATAL
        async with committed_database() as session:
            assert await transfer_complete(session, SchemaTransitionSet())
            assert await session.scalar(text("SELECT count(*) FROM information_schema.columns WHERE table_schema='public' AND table_name='memory_items' AND column_name IN ('share_id','share_kind') AND is_nullable='NO'")) == 2
    elif interrupted == "retire":
        interrupted_registry = DbAdminRegistry()
        for action in registry.actions:
            interrupted_registry.register_action(action)

        async def late_writer(session):
            await session.execute(text("""
                INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key)
                VALUES (:id,'goal_folder_reconcile','synthetic-untransferred-folder-job')
            """), {"id": late_job})

        interrupted_registry.register_reconciler(DbAdminReconciler("synthetic.legacy_writer", late_writer))
        refused = await orchestrator.synchronize_database(target_registry=interrupted_registry)
        assert refused.verdict is DbAdminVerdict.FATAL
        assert any(issue.object_name == RETIRE and "Document automation jobs were not preserved" in issue.message
                   for issue in refused.issues)
        async with committed_database.begin() as session:
            both = await session.scalars(text("SELECT id FROM memory_automation_jobs WHERE kind='goal_folder_reconcile'"))
            assert set(both) == {historical_job, late_job}
            target = await session.scalar(text("SELECT status FROM document_automation_jobs WHERE id=:id"),
                                          {"id": historical_job})
            assert target == "pending"
            assert await session.scalar(text("SELECT count(*) FROM memory_revisions WHERE item_id=:id"),
                                        {"id": expected["id"]}) == len(expected["revisions"])
            await session.execute(text("DELETE FROM memory_automation_jobs WHERE id=:id"), {"id": late_job})
            await session.execute(text("""
                UPDATE document_automation_jobs SET payload=jsonb_build_object('different',true) WHERE id=:id
            """), {"id": historical_job})
        conflict = await native_action(RETIRE, {}, phase="after_contract")
        assert conflict["status"] == "failed" and "Document automation jobs were not preserved" in conflict["message"]
        async with committed_database.begin() as session:
            assert await session.scalar(text("SELECT id FROM memory_automation_jobs WHERE id=:id"),
                                        {"id": historical_job}) == historical_job
            await session.execute(text("UPDATE document_automation_jobs SET payload='{}'::jsonb WHERE id=:id"),
                                  {"id": historical_job})
            await session.execute(text("UPDATE galaris_migration.document_independence_manifest SET transferred=false"))
        unproven = await native_action(RETIRE, {}, phase="after_contract")
        assert unproven["status"] == "failed" and "Document state must be verified" in unproven["message"]
        archive_digest = text("""
            SELECT digest FROM galaris_migration.document_independence_rows
            WHERE source='memory_revisions' AND identity=:id
        """)
        write_digest = text("""
            UPDATE galaris_migration.document_independence_rows SET digest=:digest
            WHERE source='memory_revisions' AND identity=:id
        """)
        archived_revision = expected["revisions"][0]
        async with committed_database.begin() as session:
            await session.execute(text("UPDATE galaris_migration.document_independence_manifest SET transferred=true"))
            original_digest = await session.scalar(archive_digest, {"id": archived_revision})
            await session.execute(write_digest, {"digest": "synthetic-corruption", "id": archived_revision})
        corrupted = await native_action(RETIRE, {}, phase="after_contract")
        assert corrupted["status"] == "failed" and "Document state must be verified" in corrupted["message"]
        async with committed_database.begin() as session:
            await session.execute(write_digest, {"digest": original_digest, "id": archived_revision})
            await session.execute(text("ALTER TABLE memory_items ADD COLUMN share_id uuid"))
            await session.execute(text("UPDATE memory_items SET share_id=:policy WHERE id=:id"),
                                  {"policy": expected["personal_policy"], "id": expected["private"]})
        uncontracted = await native_action(RETIRE, {}, phase="after_contract")
        assert uncontracted["status"] == "failed" and "requires contraction" in uncontracted["message"]
        async with committed_database.begin() as session:
            assert await session.scalar(text("SELECT share_id FROM memory_items WHERE id=:id"),
                                        {"id": expected["private"]}) == expected["personal_policy"]
            await session.execute(text("ALTER TABLE memory_items DROP COLUMN share_id"))
            await session.execute(text("""
                ALTER TABLE document_revisions ADD CONSTRAINT synthetic_retirement_old_revision_link
                FOREIGN KEY(id) REFERENCES memory_revisions(id) ON DELETE CASCADE NOT VALID
            """))
        uncontracted = await native_action(RETIRE, {}, phase="after_contract")
        assert uncontracted["status"] == "failed" and "requires contraction" in uncontracted["message"]
        async with committed_database.begin() as session:
            assert await session.get(DocumentRevision, archived_revision) is not None
            await session.execute(text("""
                ALTER TABLE document_revisions DROP CONSTRAINT synthetic_retirement_old_revision_link
            """))
            await session.execute(text("""
                INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref,excerpt)
                VALUES (:id,:document,'synthetic','late-provenance','Unarchived original')
            """), {"id": recent_source, "document": expected["id"]})
        late_history = await native_action(RETIRE, {}, phase="after_contract")
        assert late_history["status"] == "failed" and "changed after archival" in late_history["message"]
        async with committed_database.begin() as session:
            assert await session.scalar(text("SELECT id FROM share_configs WHERE id=:policy"),
                                        {"policy": expected["personal_policy"]}) == expected["personal_policy"]
            assert await session.scalar(text("SELECT id FROM memory_automation_jobs WHERE id=:id"),
                                        {"id": historical_job}) == historical_job
            assert await session.scalar(text("SELECT count(*) FROM memory_revisions WHERE item_id=:id"),
                                        {"id": expected["id"]}) == len(expected["revisions"])
            assert await session.scalar(text("SELECT excerpt FROM memory_sources WHERE id=:id"),
                                        {"id": recent_source}) == "Unarchived original"
            await session.execute(text("DELETE FROM memory_sources WHERE id=:id"), {"id": recent_source})
    for _ in range(2):
        result=await orchestrator.synchronize_database(target_registry=registry)
        assert result.verdict is DbAdminVerdict.CONVERGED
        async with committed_database() as session:
            document=await session.get(Document,expected["id"])
            assert document is not None
            assert (document.content,document.resource_id,document.revision)==(expected["content"],expected["body_pointer"],2)
            assert document.format_version == 1
            assert set(await session.scalars(select(DocumentRevision.format_version).where(DocumentRevision.document_id == document.id))) == {1}
            assert (document.owner_agent_id,document.keywords,document.metadata_)==(expected["owner"],["retained"],{"synthetic":True})
            assert (document.summary_content,document.summary_resource_id)==(expected["summary"],expected["summary_pointer"])
            assert document.share_id==expected["document_policy"]
            assert await session.scalar(select(DocumentTag.share_id).where(DocumentTag.id==expected["folder"]))==expected["folder_policy"]
            assert set(await session.scalars(select(DocumentRevision.id).where(DocumentRevision.document_id==document.id)))==set(expected["revisions"])
            if interrupted == "retire":
                assert await session.scalar(text("SELECT id FROM memory_automation_jobs WHERE id=:id"),
                                            {"id": historical_job}) is None
                assert await session.scalar(text("SELECT status FROM document_automation_jobs WHERE id=:id"),
                                            {"id": historical_job}) == "pending"
                assert await session.scalar(text("SELECT id FROM share_configs WHERE id=:id"),
                                            {"id": expected["personal_policy"]}) is None
                assert await session.scalar(text("SELECT item_id FROM memory_usages WHERE id=:id"),
                                            {"id": usage}) == expected["id"]
            assert await session.scalar(text("SELECT to_regclass('public.document_summary_revisions')")) is None
            assert not await session.scalar(text("SELECT EXISTS(SELECT 1 FROM information_schema.columns WHERE table_schema='public' AND table_name='documents' AND column_name='summary_document_revision')"))
            assert await session.scalar(select(MemoryItem.memory_content).where(MemoryItem.id==expected["private"]))=="<p>Private synthetic memory.</p>"
            assert not await session.scalar(text("SELECT EXISTS(SELECT 1 FROM information_schema.columns WHERE table_name='memory_items' AND column_name IN ('share_id','share_kind'))"))
            assert await transfer_complete(session,SchemaTransitionSet())
            receipt = await session.get(DbAdminActionRecord, SPLIT)
            assert receipt is not None and receipt.status == "already_satisfied" and receipt.checksum == SPLIT_CHECKSUM
            assert await session.scalar(select(DocumentURL.url).where(DocumentURL.id==expected["url"]))=="https://example.test/synthetic-source"
            assert await session.scalar(select(ShareGrant.can_write).where(ShareGrant.share_id==document.share_id,ShareGrant.agent_id==expected["reader"])) is (interrupted == "source-edit")
            if interrupted == "source-edit":
                assert await session.scalar(text("SELECT lock_version FROM memory_items WHERE id=:id"),
                                            {"id": new_companion}) == 17
            from app.messenger import Message
            contact_id = await session.scalar(select(Message.contact_memory_item_id).where(Message.id == expected["message"]))
            assert contact_id is not None
            contact = await session.get(MemoryItem, contact_id)
            assert contact.owner_agent_id == expected["owner"] and contact.node_kind == "memory"

    if interrupted is False:
        # A URL with the correct visible value but the wrong identity does not
        # discharge the historical receipt. The alias does not repair it.
        wrong_id = uuid4()
        async with committed_database.begin() as session:
            await session.execute(text("UPDATE public.document_urls SET id=:wrong WHERE id=:original"),
                {"wrong": wrong_id, "original": expected["url"]})
            assert not await transfer_complete(session, SchemaTransitionSet())
        assert (await native_action(SPLIT, {}, phase="after_expand"))["status"] == "skipped"
        refused = await native_action(SPLIT, REMOVAL, phase="after_expand")
        assert refused["status"] == "failed" and "canonical Document transfer must complete" in refused["message"]
        async with committed_database.begin() as session:
            assert (await session.get(DocumentURL, wrong_id)).document_id == expected["id"]
            assert await session.get(DocumentURL, expected["url"]) is None
            await session.execute(text("UPDATE public.document_urls SET id=:original WHERE id=:wrong"),
                {"wrong": wrong_id, "original": expected["url"]})
        assert (await native_action(SPLIT, {}, phase="after_expand"))["status"] == "already_satisfied"
