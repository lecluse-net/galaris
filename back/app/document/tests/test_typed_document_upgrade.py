"""Real schema expansion/resume and immutable binary revision lifetimes."""

from hashlib import sha256
import json
from uuid import NAMESPACE_URL, uuid4, uuid5

import pytest
from sqlalchemy import select, text

from app.document import document_service, resource_service
from app.document.content import bind_binary_content
from app.document.data import service as data_service
from app.document.data.models import Dataset, DatasetAppearance, DatasetAttachment, DatasetAppConsent, DatasetTag, DatasetTagAssignment, LegacyDataset, LegacyDatasetRevision
from app.document.models import Document, DocumentRevision, DocumentTag, DocumentTagAssignment, DocumentIcon, DocumentListPosition, DocumentAttachment, DocumentSource, DocumentURL
from app.document.sharing_inheritance import reconcile_sharing
from app.share import ShareConfig, ShareGrant
from app.document.unification import complete, finalize, preserve, preserved, register, restore_roles, roles_complete
from core import settings as settings_module
from core.authorize import Role
from core.database import get_db_session, run_postgres_command
from core.dbadmin import DbAdminAction, DbAdminActionStatus, DbAdminNativeAction, DbAdminPhase, DbAdminRegistry, DbAdminVerdict, SchemaTransitionSet, orchestrator
from core.dbadmin.models import DbAdminActionRecord
from core.native_runtime import RuntimeFeature, runtime_binary
from core.storage import FileAlias, file_path, get_storage, register_file, retire_file_reference, purge_retired_file
from core.user import UserModel, HumanActor


SOURCE_ACTION = "app.document.typed_sources"
SOURCE_CHECKSUM = "archive-dataset-sources-before-schema-expansion-v2"
LEGACY_CHECKSUM = "preserve-and-verify-dataset-content-history-acls-v1"
TRANSFER_ACTION = "app.document.typed_documents"
TRANSFER_CHECKSUM = "typed-documents-canonical-format-column-v3"
TRANSFER_CHECKSUMS = (
    "typed-documents-and-personal-classification-v1",
    "transfer-expanded-typed-documents-and-personal-classification-v2",
)
ROLE_ACTION = "app.document.typed_role_capabilities"
ROLE_CHECKSUM = "dataset-roles-retain-equivalent-document-capabilities-v1"


async def run_source_preparation(delta):
    return await run_native_document_action(SOURCE_ACTION, "before_expand", delta)


async def run_native_document_action(key, phase, delta):
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    output = await run_postgres_command(binary, "dbadmin-run-native-action", {
        "key": key, "phase": phase, "delta": delta,
    })
    return json.loads(output)


def test_typed_source_preparation_keeps_legacy_route_for_an_older_catalogue(monkeypatch):
    registry = DbAdminRegistry()
    monkeypatch.setattr(registry, "native_action_keys", lambda _group: frozenset())
    register(registry)
    action = next(action for action in registry.actions if action.key == SOURCE_ACTION)
    assert isinstance(action, DbAdminAction)
    assert action.handler is preserve and action.postcondition is preserved
    assert action.checksum == SOURCE_CHECKSUM and action.compatible_checksums == frozenset({LEGACY_CHECKSUM})
    transfer = next(action for action in registry.actions if action.key == TRANSFER_ACTION)
    assert isinstance(transfer, DbAdminAction)
    assert transfer.handler is finalize and transfer.postcondition is complete
    assert transfer.checksum == TRANSFER_CHECKSUM and transfer.compatible_checksums == frozenset(TRANSFER_CHECKSUMS)
    roles = next(action for action in registry.actions if action.key == ROLE_ACTION)
    assert isinstance(roles, DbAdminAction)
    assert roles.handler is restore_roles and roles.postcondition is roles_complete
    assert roles.phase is DbAdminPhase.AFTER_DATASET and roles.checksum == ROLE_CHECKSUM


@pytest.mark.asyncio
async def test_typed_role_restore_uses_canonical_dataset_and_never_replays_applied_grants(committed_database, monkeypatch):
    async with committed_database.begin() as db:
        active = Role(code="synthetic-typed-active", display_name="Synthetic explicit policy")
        revoked = Role(code="synthetic-typed-revoked", display_name="Synthetic prior import")
        deleted = Role(code="synthetic-typed-deleted", display_name="Synthetic retired role")
        db.add_all([active, revoked, deleted])
        await db.flush()
        active_id, revoked_id, deleted_id = active.id, revoked.id, deleted.id
        for role_id, codes in (
            (active_id, ["DATASET_READ", "DATASET_ADMIN", "DOCUMENT_EDIT"]),
            (revoked_id, ["DATASET_EDIT", "MANAGE_PRIVILEGE"]),
            (deleted_id, ["DATASET_READ"]),
        ):
            await db.execute(text("""INSERT INTO public.role_privileges (role_id,privilege_id)
                SELECT :role,id FROM public.privileges WHERE code=ANY(CAST(:codes AS text[]))"""),
                {"role": role_id, "codes": codes})
        await db.execute(text("""DROP TABLE IF EXISTS galaris_migration.typed_document_sources,
            galaris_migration.typed_document_transfers, galaris_migration.typed_document_state,
            galaris_migration.typed_document_roles"""))

    delta = {"added_columns": ["documents.storage_kind"]}
    assert (await run_source_preparation(delta))["status"] == "applied"
    async with committed_database.begin() as db:
        # A previous deployment imported this marker before its administrator
        # revoked the live grant. The marker must never be treated as a grant.
        await db.execute(text("""UPDATE galaris_migration.typed_document_roles SET applied=true
            WHERE role_id=:role AND code='DOCUMENT_EDIT'"""), {"role": revoked_id})
        await db.execute(text("DELETE FROM public.roles WHERE id=:role"), {"role": deleted_id})
        replacement = Role(code="synthetic-typed-deleted", display_name="Synthetic replacement policy")
        db.add(replacement)
        await db.flush()
        replacement_id = replacement.id
        assert replacement_id != deleted_id
        explicit_edit_id = await db.scalar(text("SELECT id FROM public.privileges WHERE code='DOCUMENT_EDIT'"))
        assert explicit_edit_id is not None
        await db.execute(text("DELETE FROM public.privileges WHERE code='DOCUMENT_ADMIN'"))

    async def grants(db, role_id):
        return dict((await db.execute(text("""SELECT p.code,p.id FROM public.role_privileges rp
            JOIN public.privileges p ON p.id=rp.privilege_id WHERE rp.role_id=:role"""), {"role": role_id})).tuples().all())

    async def markers(db):
        return {(role_id, code): applied for role_id, code, applied in (await db.execute(text("""
            SELECT role_id,code,applied FROM galaris_migration.typed_document_roles
            WHERE role_id=ANY(CAST(:roles AS integer[]))"""), {"roles": [active_id, revoked_id, deleted_id, replacement_id]})).tuples()}

    expected_archive = {(active_id, "DOCUMENT_ACCESS"): False, (active_id, "DOCUMENT_ADMIN"): False,
        (revoked_id, "DOCUMENT_EDIT"): True, (deleted_id, "DOCUMENT_ACCESS"): False}
    failed = await run_native_document_action(ROLE_ACTION, "after_dataset", delta)
    assert failed["status"] == "failed" and "privileges have not been initialized" in failed["message"]
    async with committed_database.begin() as db:
        # DOCUMENT_ACCESS exists, but its pre-error insert must roll back.
        assert set(await grants(db, active_id)) == {"DATASET_READ", "DATASET_ADMIN", "DOCUMENT_EDIT"}
        assert await markers(db) == expected_archive
        assert await db.scalar(text("SELECT id FROM public.privileges WHERE code='DOCUMENT_ADMIN'")) is None
        await db.execute(text("ALTER TABLE public.documents DROP COLUMN storage_kind CASCADE"))

    registry = DbAdminRegistry()
    register(registry)
    registry.register_native_datasets("core.authorize")
    role_action = next(action for action in registry.actions if action.key == ROLE_ACTION)
    assert isinstance(role_action, DbAdminNativeAction) and role_action.phase is DbAdminPhase.AFTER_DATASET
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _: None)
    result = await orchestrator.synchronize_database(target_registry=registry)
    assert result.verdict is DbAdminVerdict.CONVERGED, result.issues
    assert any(action.key == ROLE_ACTION and action.status is DbAdminActionStatus.APPLIED for action in result.action_results)
    async with committed_database.begin() as db:
        current = await grants(db, active_id)
        assert set(current) == {"DATASET_READ", "DATASET_ADMIN", "DOCUMENT_ACCESS", "DOCUMENT_ADMIN", "DOCUMENT_EDIT"}
        assert current["DOCUMENT_EDIT"] == explicit_edit_id
        assert current["DOCUMENT_ADMIN"] == await db.scalar(text("SELECT id FROM public.privileges WHERE code='DOCUMENT_ADMIN'"))
        assert (await db.get(Role, active_id)).display_name == "Synthetic explicit policy"
        assert set(await grants(db, revoked_id)) == {"DATASET_EDIT", "MANAGE_PRIVILEGE"}
        assert not await grants(db, replacement_id)
        assert await markers(db) == dict.fromkeys(expected_archive, True)
        receipt = await db.get(DbAdminActionRecord, ROLE_ACTION)
        assert receipt is not None and receipt.status == "applied" and receipt.checksum == ROLE_CHECKSUM
        await db.execute(text("DELETE FROM public.role_privileges WHERE role_id=:role AND privilege_id=:access"),
            {"role": active_id, "access": current["DOCUMENT_ACCESS"]})
        await db.execute(text("UPDATE public.roles SET display_name='Synthetic newer policy' WHERE id=:role"), {"role": active_id})

    assert (await run_native_document_action(ROLE_ACTION, "after_dataset", delta))["status"] == "already_satisfied"
    async with committed_database() as db:
        assert (await grants(db, active_id)) == {code: key for code, key in current.items() if code != "DOCUMENT_ACCESS"}
        assert (await db.get(Role, active_id)).display_name == "Synthetic newer policy"
        assert not await grants(db, replacement_id)
        assert await markers(db) == dict.fromkeys(expected_archive, True)


@pytest.mark.asyncio
async def test_compiled_typed_archive_matches_python_and_keeps_source_acl_after_late_failure(committed_database):
    dataset_id, unrelated_id = uuid4(), uuid4()
    async with committed_database.begin() as db:
        owner = UserModel(email="synthetic-typed-archive-owner@example.test", hashed_password="unused", is_active=True)
        peer = UserModel(email="synthetic-typed-archive-reader@example.test", hashed_password="unused", is_active=True)
        role = Role(code="synthetic-typed-archive-role")
        db.add_all([owner, peer, role])
        await db.flush()
        role_id = role.id
        await db.execute(text("""INSERT INTO role_privileges(role_id,privilege_id)
            SELECT :role,id FROM privileges WHERE code IN ('DATASET_READ','DATASET_EDIT','DATASET_ADMIN','DOCUMENT_EDIT')"""),
            {"role": role_id})
        data = LegacyDataset(id=dataset_id, owner_user_id=owner.id, title="Synthetic archive data",
            content=' {"synthetic": ["été", null]}\r\n', revision=2, metadata_={"retain": [False, 1]})
        tag = DocumentTag(name="Synthetic archive placement", user_id=owner.id)
        placements = [Document(id=identity, owner_user_id=owner.id, title=f"Synthetic archive {label}",
            document_format=kind, provider_code="native", resource_id=str(uuid4()), content=body,
            media_type="application/json" if kind == "dataset" else "text/html",
            content_hash=sha256(body.encode()).hexdigest()) for identity, label, kind, body in (
                (dataset_id, "projection", "dataset", ' {"ancienne": "é"}\r\n'),
                (unrelated_id, "unrelated", "text", "<p>Do not archive this ordinary document.</p>"),
            )]
        db.add_all([data, tag, *placements])
        await db.flush()
        share_ids = [data.share_id, *(item.share_id for item in placements)]
        db.add_all([
            LegacyDatasetRevision(dataset_id=dataset_id, revision=1, content=' {"synthetic":"hier"}\n', author_user_id=owner.id),
            DocumentRevision(document_id=dataset_id, revision=1, content='{"ancienne":true}',
                media_type="application/json", author_user_id=owner.id),
            *(DocumentTagAssignment(document_id=item.id, tag_id=tag.id, position=5) for item in placements),
            ShareGrant(share_id=data.share_id, user_id=peer.id, can_write=False),
            ShareGrant(share_id=placements[0].share_id, user_id=peer.id, can_write=True),
        ])

    async def source_state(db):
        return await db.scalar(text("""SELECT jsonb_build_object(
            'dataset', (SELECT to_jsonb(d) FROM datasets d WHERE id=:dataset),
            'history', (SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM dataset_revisions r WHERE dataset_id=:dataset),
            'documents', (SELECT jsonb_agg(to_jsonb(d) ORDER BY id) FROM documents d WHERE id IN (:dataset, :other)),
            'policy', (SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM share_configs p WHERE id=ANY(CAST(:shares AS uuid[]))),
            'grants', (SELECT jsonb_agg(to_jsonb(g) ORDER BY id) FROM share_grants g WHERE share_id=ANY(CAST(:shares AS uuid[]))),
            'role', (SELECT jsonb_agg(to_jsonb(r) ORDER BY privilege_id) FROM role_privileges r WHERE role_id=:role))"""),
            {"dataset": dataset_id, "other": unrelated_id, "shares": share_ids, "role": role_id})

    async def archived_rows(db):
        return (await db.execute(text("""SELECT source,identity,snapshot,digest
            FROM galaris_migration.typed_document_sources ORDER BY source,identity"""))).all()

    async with committed_database.begin() as db:
        await db.execute(text("""DROP TABLE IF EXISTS galaris_migration.typed_document_sources,
            galaris_migration.typed_document_transfers, galaris_migration.typed_document_state,
            galaris_migration.typed_document_roles"""))
        await db.execute(text("DELETE FROM dbadmin_actions WHERE key=:key"), {"key": SOURCE_ACTION})
    assert (await run_source_preparation({"added_columns": ["documents.summary_content"]}))["status"] == "skipped"
    delta = SchemaTransitionSet(added_tables=frozenset({"documents"}))
    async with committed_database() as db:
        assert await db.get(DbAdminActionRecord, SOURCE_ACTION) is None
        before = await source_state(db)
        await preserve(db, delta)
        assert await preserved(db, delta)
        reference = await archived_rows(db)
        await db.rollback()
    assert ("documents", dataset_id) in {(row.source, row.identity) for row in reference}
    assert unrelated_id not in {row.identity for row in reference}
    assert {row.source for row in reference} >= {"datasets", "dataset_revisions", "document_revisions", "document_tag_assignments"}

    async with committed_database.begin() as db:
        await db.execute(text("""CREATE TABLE galaris_migration.typed_document_sources (
            source text NOT NULL, identity uuid NOT NULL, snapshot jsonb NOT NULL,
            digest text NOT NULL, PRIMARY KEY(source,identity),
            CONSTRAINT synthetic_stop_late_copy CHECK (source <> 'document_tag_assignments'))"""))
    failed = await run_source_preparation({"added_tables": ["documents"]})
    assert failed["status"] == "failed" and "synthetic_stop_late_copy" in failed["message"]
    async with committed_database.begin() as db:
        assert not await archived_rows(db)
        assert await source_state(db) == before
        assert await db.scalar(text("SELECT to_regclass('galaris_migration.typed_document_roles')")) is None
        assert await db.scalar(text("SELECT to_regclass('galaris_migration.typed_document_transfers')")) is None
        await db.execute(text("ALTER TABLE galaris_migration.typed_document_sources DROP CONSTRAINT synthetic_stop_late_copy"))
    # A recorded failed attempt is an independent reason to retry.
    assert (await run_source_preparation({}))["status"] == "applied"
    assert (await run_source_preparation({"added_tables": ["documents"]}))["status"] == "already_satisfied"
    async with committed_database.begin() as db:
        assert await archived_rows(db) == reference
        assert await source_state(db) == before
        codes = await db.scalars(text("""SELECT code FROM galaris_migration.typed_document_roles
            WHERE role_id=:role AND NOT applied ORDER BY code"""), {"role": role_id})
        assert codes.all() == ["DOCUMENT_ACCESS", "DOCUMENT_ADMIN", "DOCUMENT_EDIT"]
        await db.execute(text("""UPDATE galaris_migration.typed_document_sources SET digest='synthetic-damage'
            WHERE source='datasets' AND identity=:id"""), {"id": dataset_id})
    assert (await run_source_preparation({"added_tables": ["documents"]}))["status"] == "deferred"
    async with committed_database() as db:
        assert await source_state(db) == before
        assert not await preserved(db, delta)
        assert await db.scalar(text("""SELECT digest FROM galaris_migration.typed_document_sources
            WHERE source='datasets' AND identity=:id"""), {"id": dataset_id}) == "synthetic-damage"


@pytest.mark.asyncio
async def test_compiled_transfer_matches_python_and_does_not_restore_revoked_grants(committed_database):
    identity, parent, child = uuid4(), uuid4(), uuid4()
    share = uuid5(NAMESPACE_URL, f"galaris:typed-document:{identity}")
    parent_folder = uuid5(NAMESPACE_URL, f"galaris:data-folder:{parent}")
    child_folder = uuid5(NAMESPACE_URL, f"galaris:data-folder:{child}")
    active_text = ' {"dataset": ["été", null]}\r\n'
    async with committed_database.begin() as db:
        users = [UserModel(email=f"synthetic-typed-transfer-{name}@example.test", hashed_password="unused", is_active=True)
                 for name in ("owner", "reader", "outsider")]
        db.add_all(users)
        await db.flush()
        owner, reader, outsider = (user.id for user in users)
        source = LegacyDataset(id=identity, owner_user_id=owner, title="Synthetic legacy Dataset",
            content=active_text, revision=2, lock_version=5, keywords=["synthetic"], summary_content="Résumé retenu — é.")
        previous = Document(id=identity, owner_user_id=owner, title="Synthetic obsolete Dataset projection",
            document_format="dataset", media_type="application/json", provider_code="native", resource_id=str(uuid4()),
            content="{}", content_hash=sha256(b"{}").hexdigest(), visibility="shared")
        old_folder = DocumentTag(name="Synthetic obsolete shared tag", user_id=owner, global_access=2)
        db.add_all([source, previous, old_folder, DatasetTag(id=parent, user_id=owner, name="Synthetic parent")])
        await db.flush()
        db.add(DatasetTag(id=child, parent_id=parent, user_id=owner, name="Synthetic child", position=11))
        await db.flush()
        old_share, old_folder_id = previous.share_id, old_folder.id
        old_revision, source_revision = uuid4(), uuid4()
        db.add_all([
            LegacyDatasetRevision(id=source_revision, dataset_id=identity, revision=1,
                content=' {"dataset": "hier"}\n', author_user_id=owner),
            DocumentRevision(id=old_revision, document_id=identity, revision=1, content="{}", media_type="application/json"),
            DocumentTagAssignment(tag_id=old_folder_id, document_id=identity, position=4),
            DatasetTagAssignment(tag_id=child, dataset_id=identity, position=7),
            DatasetAppearance(user_id=owner, dataset_id=identity, icon="emoji:1F4D6", position=13, at_root=False),
            ShareGrant(share_id=source.share_id, user_id=reader, can_write=True),
            ShareGrant(share_id=old_share, user_id=outsider, can_write=True),
        ])
        await db.execute(text("""DROP TABLE IF EXISTS galaris_migration.typed_document_sources,
            galaris_migration.typed_document_transfers, galaris_migration.typed_document_state,
            galaris_migration.typed_document_roles"""))

    async def transferred(db):
        return await db.scalar(text("""SELECT jsonb_build_object(
            'document', (SELECT to_jsonb(d) FROM documents d WHERE id=:id),
            'revisions', (SELECT jsonb_agg(to_jsonb(r) ORDER BY revision) FROM document_revisions r WHERE document_id=:id),
            'policy', (SELECT to_jsonb(s)-'created_at' FROM share_configs s WHERE id=:share),
            'grants', (SELECT jsonb_agg(to_jsonb(g) ORDER BY id) FROM share_grants g WHERE share_id=:share),
            'folders', (SELECT jsonb_agg(to_jsonb(f) ORDER BY id) FROM document_tags f WHERE id IN (:parent, :child)),
            'placements', (SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM document_tag_assignments p WHERE document_id=:id),
            'icon', (SELECT to_jsonb(i) FROM document_icons i WHERE document_id=:id AND user_id=:owner),
            'position', (SELECT to_jsonb(p) FROM document_list_positions p WHERE document_id=:id AND user_id=:owner))"""),
            {"id": identity, "share": share, "parent": parent_folder, "child": child_folder, "owner": owner})

    raw_delta = {"added_columns": ["documents.storage_kind"]}
    delta = SchemaTransitionSet(added_columns=frozenset(raw_delta["added_columns"]))
    assert (await run_source_preparation(raw_delta))["status"] == "applied"
    async with committed_database() as db:
        await finalize(db, delta)
        assert await complete(db, delta)
        reference = await transferred(db)
        await db.rollback()
    assert (await run_native_document_action(TRANSFER_ACTION, "after_expand", raw_delta))["status"] == "applied"
    async with get_db_session() as db:
        assert await transferred(db) == reference
        assert await db.get(ShareConfig, old_share) is not None
        assert await db.scalar(text("SELECT created_at IS NOT NULL FROM share_configs WHERE id=:id"), {"id": share})
        assert await db.scalar(select(ShareGrant.id).where(ShareGrant.share_id == share, ShareGrant.user_id == reader)) == (
            uuid5(share, f"user_id:{reader}"))
        revision = await db.get(DocumentRevision, old_revision)
        assert revision is not None and revision.resource_id == str(source_revision) and revision.author_user_id == owner
        folder = await db.get(DocumentTag, child_folder)
        assert folder is not None and folder.parent_id == parent_folder and folder.global_access == 0
        assert await db.scalar(select(DocumentTagAssignment.tag_id).where(DocumentTagAssignment.document_id == identity)) == child_folder
        assert await db.scalar(text("""SELECT snapshot->>'tag_id' FROM galaris_migration.typed_document_sources
            WHERE source='document_tag_assignments' AND snapshot->>'document_id'=:id"""),
            {"id": str(identity)}) == str(old_folder_id)
        await reconcile_sharing()
        current = await data_service.record(identity, HumanActor(reader), write=True)
        assert current.content == active_text
        with pytest.raises(data_service.DatasetNotFoundError):
            await data_service.record(identity, HumanActor(outsider))
        changed = await data_service.replace(identity, HumanActor(owner), content='{"later":true}', expected_revision=2)
        await data_service.set_grant(identity, HumanActor(owner), kind="user", principal=reader,
            can_write=None, expected_lock_version=changed.lock_version)

    assert (await run_native_document_action(TRANSFER_ACTION, "after_expand", raw_delta))["status"] == "already_satisfied"
    async with get_db_session() as db:
        assert (await data_service.record(identity, HumanActor(owner))).content == '{"later":true}'
        with pytest.raises(data_service.DatasetNotFoundError):
            await data_service.record(identity, HumanActor(reader))
        assert await db.scalar(text("SELECT content FROM datasets WHERE id=:id"), {"id": identity}) == active_text

    unrelated = uuid4()
    async with committed_database.begin() as db:
        db.add_all([
            LegacyDataset(id=unrelated, owner_user_id=owner, title="Synthetic conflicting Dataset", content="{}"),
            Document(id=unrelated, owner_user_id=owner, title="Synthetic independent Text", provider_code="native",
                resource_id=str(uuid4()), content="<p>Keep this Text.</p>", content_hash=sha256(b"<p>Keep this Text.</p>").hexdigest()),
        ])
    assert (await run_source_preparation(raw_delta))["status"] == "applied"
    conflict = await run_native_document_action(TRANSFER_ACTION, "after_expand", raw_delta)
    assert conflict["status"] == "failed" and "unrelated Document identity" in conflict["message"]
    async with committed_database() as db:
        assert await db.scalar(select(Document.content).where(Document.id == unrelated)) == "<p>Keep this Text.</p>"
        assert await db.scalar(select(Document.content).where(Document.id == identity)) == '{"later":true}'


async def text_document_snapshot(connection, identity, folder, file):
    """Compare all persisted source fields except the explicit type/schema delta."""
    predicates = {
        "documents": "id=:id", "document_revisions": "document_id=:id",
        "document_tags": "id=:folder", "document_tag_assignments": "document_id=:id",
        "document_icons": "document_id=:id", "document_list_positions": "document_id=:id",
        "document_attachments": "document_id=:id", "document_sources": "document_id=:id",
        "document_urls": "document_id=:id", "files": "id=:file", "file_aliases": "file_id=:file",
        "share_configs": "id IN (SELECT share_id FROM documents WHERE id=:id UNION SELECT share_id FROM document_tags WHERE id=:folder)",
        "share_grants": "share_id IN (SELECT share_id FROM documents WHERE id=:id UNION SELECT share_id FROM document_tags WHERE id=:folder)",
    }
    excluded = {
        "documents": ["document_type", "document_format", "storage_kind", "file_id", "creation_key", "creation_fingerprint", "summary_media_type",
                      "summary_generated", "summary_pending", "summary_source_text"],
        "document_revisions": ["author_user_id", "storage_kind", "file_id", "document_source_revision_id"],
        "document_list_positions": ["at_root"],
    }
    return {table: await connection.scalar(text(f"SELECT coalesce(jsonb_agg(to_jsonb(r) - CAST(:excluded AS text[]) ORDER BY r.id),'[]'::jsonb) FROM {table} r WHERE {predicate}"),
        {"id": identity, "folder": folder, "file": file, "excluded": excluded.get(table, [])}) for table, predicate in predicates.items()}


@pytest.mark.asyncio
@pytest.mark.parametrize("interrupted", [None, *TRANSFER_CHECKSUMS])
async def test_old_dataset_schema_upgrades_and_resumes_without_losing_sources(committed_database, monkeypatch, interrupted):
    engine = committed_database.kw["bind"]
    monkeypatch.setattr(settings_module, "POSTGRES_DB", engine.url.database)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    identity = uuid4()
    text_identity = uuid4()
    folder_identity = uuid4()
    attachment_identity, consent_identity = uuid4(), uuid4()
    text_folder, text_file = uuid4(), uuid4()
    prose_source = '<article lang="fr"><h1>Été — référence synthétique</h1>\r\n<form><input name="n" value="é"></form><script>const value = "<keep>";</script></article>'
    prose_history = '<p>Version initiale synthétique — é\u00a0fin.</p>\r\n'
    prose_summary = '<p>Description manuelle synthétique — conservée.</p>'
    attachment_bytes = b"synthetic-text-attachment\x00\xff\x01"
    attachment_path = file_path(text_file)
    attachment_path.parent.mkdir(parents=True, exist_ok=True)
    attachment_path.write_bytes(attachment_bytes)
    source = ' {"synthetic": [false, "é", null]}\n'
    # Reconstruct source FKs as well as columns: Atlas must only redirect these
    # populated references after the canonical Document identity exists.
    async with engine.begin() as connection:
        for table in ("dataset_attachments", "dataset_app_consents", "dataset_tag_assignments", "dataset_appearances"):
            await connection.execute(text(f'ALTER TABLE {table} DROP CONSTRAINT {table}_dataset_id_fkey'))
            await connection.execute(text(f'ALTER TABLE {table} ADD CONSTRAINT {table}_dataset_id_fkey FOREIGN KEY(dataset_id) REFERENCES datasets(id)'))
    async with get_db_session() as session:
        owner = UserModel(email="synthetic-document-upgrade@example.test", hashed_password="unused", is_active=True)
        session.add(owner)
        await session.flush()
        session.add(LegacyDataset(id=identity, owner_user_id=owner.id, title="Synthetic old data",
            content=source, revision=1, keywords=["preserved"], metadata_={"synthetic": True}))
        session.add(Document(id=text_identity, owner_user_id=owner.id, title="Synthetic old HTML",
            document_format="html", provider_code="native", resource_id=str(text_identity),
            content=prose_source, content_hash=sha256(prose_source.encode()).hexdigest(), size_bytes=len(prose_source.encode()), revision=2,
            keywords=["synthétique", "manuel"], metadata_={"synthetic": {"nested": [1, False, None]}},
            summary_content=prose_summary, summary_resource_id=str(uuid4()), summary_content_hash=sha256(prose_summary.encode()).hexdigest(),
            summary_size_bytes=len(prose_summary.encode()), summary_generated=False, summary_source_text="Synthetic baseline",
            content_type="text", media_type="text/html", content_profile_version=1))
        await session.flush()
        peer = UserModel(email="synthetic-document-upgrade-reader@example.test", hashed_password="unused", is_active=True)
        session.add_all([peer, DocumentTag(id=text_folder, user_id=owner.id, name="Synthetic Text folder", position=4)])
        await session.flush()
        prose = await session.get(Document, text_identity)
        session.add_all([
            DocumentTagAssignment(document_id=text_identity, tag_id=text_folder, position=11),
            DocumentIcon(user_id=owner.id, document_id=text_identity, icon="emoji:1F4D6"),
            DocumentListPosition(user_id=owner.id, document_id=text_identity, position=6, at_root=False),
            ShareGrant(share_id=prose.share_id, user_id=peer.id, can_write=False),
            DocumentSource(document_id=text_identity, source_kind="synthetic", source_ref="https://example.test/synthetic-proof", metadata_={"synthetic": True}),
            DocumentURL(document_id=text_identity, url="https://example.test/synthetic-location"),
            DocumentAttachment(id=text_file, document_id=text_identity),
        ])
        await register_file(text_file, name="synthetic-proof.bin", media_type="application/octet-stream", alias=f"document://{text_identity}/attachments/{text_file}")
        for version, content in ((1, prose_history), (2, prose_source)):
            session.add(DocumentRevision(document_id=text_identity, revision=version, provider_code="native", resource_id=str(uuid4()),
                content=content, content_hash=sha256(content.encode()).hexdigest(), title="Synthetic old HTML",
                content_type="text", media_type="text/html", content_profile_version=1, metadata_={"synthetic_revision": version}))
        session.add(LegacyDatasetRevision(dataset_id=identity, revision=1, content=source, author_user_id=owner.id))
        session.add(DatasetTag(id=folder_identity, user_id=owner.id, name="Synthetic source folder", icon="folder:blue", position=9))
        await session.flush()
        session.add_all([
            DatasetTagAssignment(dataset_id=identity, tag_id=folder_identity, position=7),
            DatasetAppearance(dataset_id=identity, user_id=owner.id, icon="emoji:1F680", position=3, at_root=False),
            DatasetAttachment(id=attachment_identity, dataset_id=identity, uri=f"file://{uuid4()}",
                name="synthetic.txt", media_type="text/plain", size_bytes=0),
            DatasetAppConsent(id=consent_identity, dataset_id=identity, document_id=text_identity,
                user_id=owner.id, app_key="synthetic-form", alias="values", document_revision=1, access="read"),
        ])
    async with engine.begin() as connection:
        await connection.execute(text("CREATE TABLE document_summary_revisions (id uuid PRIMARY KEY, document_id uuid, provider_code text, resource_id text, content text)"))
        await connection.execute(text("INSERT INTO document_summary_revisions SELECT :revision,id,'native',summary_resource_id,summary_content FROM documents WHERE id=:id"),
            {"revision": uuid4(), "id": text_identity})
        await connection.execute(text("INSERT INTO document_summary_revisions VALUES (:revision,:id,'native',:pointer,'<p>Previous synthetic description — é.</p>')"),
            {"revision": uuid4(), "id": text_identity, "pointer": str(uuid4())})
        before_summaries = await connection.scalar(text("SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM document_summary_revisions r"))
        for table in ("typed_document_sources", "typed_document_transfers", "typed_document_state", "typed_document_roles"):
            await connection.execute(text(f"DROP TABLE IF EXISTS galaris_migration.{table}"))
        # These additions were absent in the released 0.2.0 schema. Keeping them
        # here previously hid a BEFORE_EXPAND query against nonexistent columns.
        for column in ("storage_kind", "file_id", "creation_key", "creation_fingerprint", "summary_media_type",
                       "summary_generated", "summary_pending", "summary_source_text"):
            await connection.execute(text(f"ALTER TABLE documents DROP COLUMN {column} CASCADE"))
        for column in ("summary_content", "summary_generated", "summary_pending", "summary_source_text"):
            await connection.execute(text(f"ALTER TABLE datasets DROP COLUMN {column} CASCADE"))
        await connection.execute(text("ALTER TABLE dataset_appearances DROP COLUMN at_root"))
        await connection.execute(text("ALTER TABLE document_list_positions DROP COLUMN at_root"))
        for column in ("author_user_id", "storage_kind", "file_id", "document_source_revision_id"):
            await connection.execute(text(f"ALTER TABLE document_revisions DROP COLUMN {column} CASCADE"))
        await connection.execute(text("ALTER TABLE documents RENAME COLUMN document_format TO document_type"))
        before_text = await text_document_snapshot(connection, text_identity, text_folder, text_file)
    registry = DbAdminRegistry()
    register(registry)
    assert isinstance(next(action for action in registry.actions if action.key == SOURCE_ACTION), DbAdminNativeAction)
    assert isinstance(next(action for action in registry.actions if action.key == TRANSFER_ACTION), DbAdminNativeAction)
    registry.register_native_actions("app.document.formats")
    from app.document.summary_retirement import register as register_summary_retirement
    register_summary_retirement(registry)
    if interrupted:
        # Resume a journal written by the published 0.3.0 preparation, whose
        # destination-column query failed before schema expansion.
        async with get_db_session() as session:
            await session.merge(DbAdminActionRecord(key=SOURCE_ACTION, phase="before_expand",
                checksum=LEGACY_CHECKSUM, status="failed",
                last_error="Synthetic published preparation failed before expansion"))
            await session.merge(DbAdminActionRecord(key=TRANSFER_ACTION, phase="after_expand", checksum=interrupted,
                status="failed", last_error="Synthetic published transfer interrupted"))
        failed_registry = DbAdminRegistry()
        for action in registry.actions:
            failed_registry.register_action(action)

        async def inject_final_conversion_failure(session, _delta):
            # The intermediate Dataset projection is valid. Only its final
            # conversion fails, after creating the new policy and revisions.
            await session.execute(text(f"""ALTER TABLE public.documents ADD CONSTRAINT synthetic_final_dataset_format
                CHECK(id <> '{identity}'::uuid OR document_format <> 'data') NOT VALID"""))

        async def failure_installed(session, _delta):
            return bool(await session.scalar(text("""SELECT EXISTS(SELECT 1 FROM pg_constraint
                WHERE conrelid='public.documents'::regclass AND conname='synthetic_final_dataset_format')""")))

        failed_registry.register_action(DbAdminAction(
            key="app.document.typed_document_test_guard", phase=DbAdminPhase.AFTER_EXPAND,
            checksum="synthetic-test-guard", predicate=lambda _: True,
            handler=inject_final_conversion_failure, postcondition=failure_installed,
        ))
        failed = await orchestrator.synchronize_database(target_registry=failed_registry)
        assert failed.verdict is DbAdminVerdict.FATAL
        assert any(action.key == SOURCE_ACTION and action.status is DbAdminActionStatus.APPLIED
                   for action in failed.action_results)
        assert any(issue.fatal and issue.object_name == TRANSFER_ACTION and "synthetic_final_dataset_format" in issue.message
                   for issue in failed.issues)
        async with get_db_session() as session:
            receipt = await session.get(DbAdminActionRecord, SOURCE_ACTION)
            assert receipt is not None and receipt.status == "applied" and receipt.checksum == SOURCE_CHECKSUM
            receipt = await session.get(DbAdminActionRecord, TRANSFER_ACTION)
            assert receipt is not None and receipt.status == "failed" and receipt.checksum == TRANSFER_CHECKSUM
        async with engine.connect() as connection:
            assert await connection.scalar(text("SELECT content FROM datasets WHERE id=:id"), {"id": identity}) == source
            # The archive is the pre-expansion durability guarantee; creating the
            # canonical row now waits for its destination columns to exist.
            assert await connection.scalar(text("SELECT content FROM documents WHERE id=:id"), {"id": identity}) is None
            assert await connection.scalar(text("SELECT identity FROM galaris_migration.typed_document_transfers WHERE identity=:id"), {"id": identity}) is None
            assert await connection.scalar(text("SELECT id FROM share_configs WHERE id=:id"),
                {"id": uuid5(NAMESPACE_URL, f"galaris:typed-document:{identity}")}) is None
            assert await connection.scalar(text("SELECT snapshot->>'content' FROM galaris_migration.typed_document_sources WHERE source='datasets' AND identity=:id"), {"id": identity}) == source
            assert await text_document_snapshot(connection, text_identity, text_folder, text_file) == before_text
            assert attachment_path.read_bytes() == attachment_bytes
            assert await connection.scalar(text("SELECT to_regclass('public.document_summary_revisions')")) is not None
            assert await connection.scalar(text("SELECT jsonb_agg(snapshot ORDER BY identity) FROM galaris_migration.document_summary_history_sources")) == before_summaries
        async with engine.begin() as connection:
            await connection.execute(text("ALTER TABLE public.documents DROP CONSTRAINT synthetic_final_dataset_format"))
    for _ in range(2):
        result = await orchestrator.synchronize_database(target_registry=registry)
        assert result.verdict is DbAdminVerdict.CONVERGED, result.issues
        async with get_db_session() as session:
            document = await session.get(Dataset, identity)
            assert document is not None and document.content == source
            assert document.document_format == "data" and document.storage_kind == "text"
            assert document.keywords == ["preserved"] and document.metadata_ == {"synthetic": True}
            assert document.share_id == uuid5(NAMESPACE_URL, f"galaris:typed-document:{identity}")
            receipt = await session.get(DbAdminActionRecord, TRANSFER_ACTION)
            assert receipt is not None and receipt.status == "applied" and receipt.checksum == TRANSFER_CHECKSUM
            prose = await session.get(Document, text_identity)
            assert prose.document_format == "text" and prose.content == prose_source
            revision = await session.scalar(select(DocumentRevision).where(DocumentRevision.document_id == identity))
            assert revision.content == source and revision.author_user_id is not None
            folder = await session.get(DocumentTag, uuid5(NAMESPACE_URL, f"galaris:data-folder:{folder_identity}"))
            assert folder.name == "Synthetic source folder" and folder.position == 9
            assert await session.scalar(select(DocumentTagAssignment.position).where(
                DocumentTagAssignment.document_id == identity, DocumentTagAssignment.tag_id == folder.id)) == 7
            assert await session.scalar(select(DocumentIcon.icon).where(DocumentIcon.document_id == identity)) == "emoji:1F680"
            assert await session.scalar(select(DocumentListPosition.position).where(DocumentListPosition.document_id == identity)) == 3
            assert (await session.get(DatasetAttachment, attachment_identity)).dataset_id == identity
            assert (await session.get(DatasetAppConsent, consent_identity)).access == "read"
        async with engine.connect() as connection:
            assert await connection.scalar(text("SELECT content FROM datasets WHERE id=:id"), {"id": identity}) == source
            assert await text_document_snapshot(connection, text_identity, text_folder, text_file) == before_text
            assert attachment_path.read_bytes() == attachment_bytes
            assert await connection.scalar(text("SELECT to_regclass('public.document_summary_revisions')")) is None
            assert await connection.scalar(text("SELECT jsonb_agg(snapshot ORDER BY identity) FROM galaris_migration.document_summary_history_sources")) == before_summaries
    # Historical content remains usable through the actual restore command.
    from app.document.inline_content import register_content
    register_content()
    async with get_db_session() as session:
        prose = await session.get(Document, text_identity)
        await resource_service.restore_document_content_revision(text_identity, 1,
            expected_revision=2, actor_agent_id=HumanActor(prose.owner_user_id))
        await session.refresh(prose)
        # Restoration creates a normalized editor version. The original archived
        # HTML, including trailing CRLF, remains available without alteration.
        assert prose.content == prose_history.rstrip() and prose.revision == 3
        archived = await resource_service.get_document_content_revision(text_identity, 1, actor_agent_id=HumanActor(prose.owner_user_id))
        assert archived.content == prose_history
        assert prose.summary_content == prose_summary and prose.keywords == ["synthétique", "manuel"]
        assert attachment_path.read_bytes() == attachment_bytes


@pytest.mark.asyncio
async def test_binary_historical_reference_preserves_exact_bytes(db, agents, memory_storage):
    owner, _ = agents
    document = await document_service.create_document(owner_agent_id=owner.id,
        title="Synthetic storage lifetime", content="<p>Initial</p>", task_id=None)
    identity = uuid4()
    path = file_path(identity)
    path.parent.mkdir(parents=True, exist_ok=True)
    source = b"synthetic-binary\x00\xff\x01"
    path.write_bytes(source)
    file = await register_file(identity, name="synthetic.bin", media_type="application/octet-stream", alias="file://synthetic-source")
    document.revision = 2
    await bind_binary_content(document, identity)
    db.add(DocumentRevision(document_id=document.id, revision=2, file_id=identity, storage_kind="file",
        provider_code="native", resource_id=str(identity), content=None, content_type="binary",
        media_type=file.media_type, content_hash=file.sha256, title=document.title))
    await db.commit()
    assert await get_storage("native").read(str(identity)) == source
    document.file_id, document.storage_kind = None, "text"
    document.content, document.resource_id = "<p>Later</p>", str(uuid4())
    await db.commit()
    await retire_file_reference("file://synthetic-source")
    await db.commit()
    assert not await purge_retired_file(identity)
    assert await get_storage("native").read(str(identity)) == source
    assert path.read_bytes() == source
    await resource_service.delete_document(document.id, actor_agent_id=owner.id)
    assert document.file_id is None and document.storage_kind == "text"
    assert await db.scalar(select(FileAlias.id).where(FileAlias.file_id == identity)) is None
