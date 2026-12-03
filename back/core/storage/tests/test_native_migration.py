"""Exercise the two compiled phases and their receipts on a disposable DB and mounts."""

import hashlib
import json
from uuid import uuid4

import pytest
from sqlalchemy import text

from app.agent import Agent, Title
from app.connection import Connection
from app.messenger import attachment_resource_uri
from core.dbadmin import DbAdminActionStatus, DbAdminPhase, DbAdminRegistry, SchemaTransitionSet
from core.dbadmin.actions import run_actions
from core.storage.disk import file_key
from core.user import UserModel
from file_storage_composition import register_dbadmin
from tests.native_storage import native_storage_mounts as native_storage_mounts


@pytest.mark.asyncio
async def test_compiled_file_migration_resumes_both_phases_without_losing_a_source(dbadmin_db, native_storage_mounts):
    db = dbadmin_db
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    assert registry.native_action_keys("core.storage") == {
        "core.storage.transfer_internal_files", "core.storage.remove_verified_legacy_sources",
    }
    chat_id, doc_file, document, message = [uuid4() for _ in range(4)]
    room = "synthetic/é:% room"
    chat_uri = attachment_resource_uri("chat", room, chat_id)
    doc_uri = f"document://{document}/attachments/{doc_file}"
    archive_uri = f"archive-file://memory-document-split/{document}/{doc_file}"
    chat_config = dict(name="Synthetic chat.txt", media_type="text/plain")
    document_config = dict(name="Synthetic retained.txt", media_type="text/plain")
    root = native_storage_mounts.managed
    chat_path = native_storage_mounts.chat / "attachments" / chat_id.hex[:2] / chat_id.hex
    doc_path = native_storage_mounts.memory / doc_file.hex[:2] / str(doc_file)
    managed_chat, managed_doc = root / file_key(chat_id), root / file_key(doc_file)
    manifest = root / ".migration/internal-files.json"
    assert not manifest.exists()  # These are disposable release mounts, never a live volume.

    async def phase(current: DbAdminPhase, status: DbAdminActionStatus, diagnostic: str = "") -> None:
        results, issues = await run_actions(registry, current, SchemaTransitionSet())
        assert [result.status for result in results] == [status], (results, issues)
        assert diagnostic in results[0].message

    manager = UserModel(email=f"storage-{uuid4().hex}@example.test", hashed_password="unused")
    agent = Agent(user=manager, title=Title(label="Synthetic storage migration", gender="X"), code=f"migration-{uuid4().hex}",
                  first_name="Synthetic", last_name="Owner", agent_driver="internal")
    db.add(agent)
    await db.flush()
    chat_service = await db.scalar(text("SELECT id FROM services WHERE code = 'chat'"))
    connection = Connection(service_id=chat_service, agent_id=agent.id, active=True)
    db.add(connection)
    await db.flush()
    await db.execute(text("INSERT INTO messenger_files (id, connection_id, name, mime_type) "
                          "VALUES (:id, :connection, :name, :media_type)"),
                     {"id": chat_id, "connection": connection.id, **chat_config})
    await db.execute(text("INSERT INTO messenger_messages (id, connection_id, platform, remote_message_id, direction, room_id) "
                          "VALUES (:id, :connection, 'internal', 'synthetic', 'outbound', :room)"),
                     {"id": message, "connection": connection.id, "room": room})
    await db.execute(text("INSERT INTO messenger_message_files (message_id, position, file_id) VALUES (:id, 0, :file_id)"),
                     {"id": message, "file_id": chat_id})
    await db.execute(text("CREATE SCHEMA IF NOT EXISTS galaris_migration"))
    await db.execute(text("""CREATE TABLE IF NOT EXISTS galaris_migration.memory_document_split_rows (
           id uuid DEFAULT gen_random_uuid() PRIMARY KEY, table_name text NOT NULL, row_key text NOT NULL,
           snapshot jsonb NOT NULL, digest text NOT NULL, UNIQUE (table_name, row_key))"""))
    snapshot = {"id": str(document), "metadata": {"retained_document_attachments": [
        {"id": str(doc_file), **document_config},
    ]}}
    await db.execute(text("""INSERT INTO galaris_migration.memory_document_split_rows (table_name,row_key,snapshot,digest)
             VALUES ('memory_items', :key, cast(:snapshot as jsonb), 'synthetic')"""),
                     {"key": str(document), "snapshot": json.dumps(snapshot)})
    for action in registry.actions:
        await db.execute(text("""INSERT INTO dbadmin_actions (key, phase, checksum, status)
          VALUES (:key, :phase, 'verified-inventory-v1', 'deferred')
          ON CONFLICT (key) DO UPDATE SET status = 'deferred', finished_at = NULL"""),
                         {"key": action.key, "phase": action.phase.value})
    # Fail the native receipt immediately after successful storage registration.
    await db.execute(text("""ALTER TABLE dbadmin_actions ADD CONSTRAINT synthetic_block_file_receipt
        CHECK (key <> 'core.storage.transfer_internal_files' OR status <> 'applied') NOT VALID"""))
    await db.commit()

    def frozen_entry(kind, file_id, config, aliases, contents):
        return {"kind": kind, "uuid": str(file_id), **config, "aliases": sorted(aliases),
                "size": len(contents), "sha256": hashlib.sha256(contents).hexdigest()}

    try:
        for path, contents in ((chat_path, b"chat bytes"), (doc_path, b"archived bytes")):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(contents)
        # A manifest written by the old Python action must remain immutable.
        manifest.parent.mkdir(parents=True, exist_ok=True)
        old_manifest = json.dumps({"version": 1, "files": {
            f"chat:{chat_id}": frozen_entry("chat", chat_id, chat_config, [chat_uri], b"chat bytes"),
            f"document:{doc_file}": frozen_entry("document", doc_file, document_config, [doc_uri, archive_uri], b"archived bytes"),
        }}, sort_keys=True).encode()
        manifest.write_bytes(old_manifest)

        await phase(DbAdminPhase.AFTER_EXPAND, DbAdminActionStatus.FAILED, "synthetic_block_file_receipt")
        assert [managed_chat.read_bytes(), managed_doc.read_bytes()] == [b"chat bytes", b"archived bytes"]
        assert not await db.scalar(text("SELECT 1 FROM files WHERE id = ANY(:ids)"), {"ids": [chat_id, doc_file]})
        await db.commit()
        await phase(DbAdminPhase.AFTER_CONTRACT, DbAdminActionStatus.FAILED, "all sources retained")
        assert chat_path.is_file() and doc_path.is_file()

        await db.execute(text("ALTER TABLE dbadmin_actions DROP CONSTRAINT synthetic_block_file_receipt"))
        await db.commit()
        await phase(DbAdminPhase.AFTER_EXPAND, DbAdminActionStatus.APPLIED)
        observed = await db.execute(text("SELECT uri, file_id FROM file_aliases WHERE file_id = ANY(:ids)"),
                                    {"ids": [chat_id, doc_file]})
        assert dict(observed.tuples().all()) == {chat_uri: chat_id, doc_uri: doc_file, archive_uri: doc_file}
        await db.commit()

        managed_doc.write_bytes(b"corrupt destination")
        await phase(DbAdminPhase.AFTER_CONTRACT, DbAdminActionStatus.FAILED, "integrity verification")
        assert chat_path.is_file() and doc_path.is_file()
        managed_doc.write_bytes(b"archived bytes")
        chat_path.unlink()  # interruption after the first validated unlink
        await phase(DbAdminPhase.AFTER_CONTRACT, DbAdminActionStatus.APPLIED)
        assert not chat_path.exists() and not doc_path.exists()
        assert manifest.read_bytes() == old_manifest
        assert [managed_chat.read_bytes(), managed_doc.read_bytes()] == [b"chat bytes", b"archived bytes"]
        assert await run_actions(registry, DbAdminPhase.AFTER_CONTRACT, SchemaTransitionSet()) == ((), ())
    finally:
        for path in (manifest, chat_path, doc_path, managed_chat, managed_doc):
            path.unlink(missing_ok=True)
