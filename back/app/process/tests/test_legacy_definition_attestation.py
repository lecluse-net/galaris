"""An exact read-only migration receipt for Document-backed BPMN source evidence."""

from datetime import datetime, timezone
from hashlib import sha256
import json
from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.agent import Agent, Title
from app.document import Document, DocumentRevision, legacy_process_snapshot
from app.process.bpmn import to_bpmn
from app.process.models import ProcessDefinition
from app.process.tests.test_native_bpmn import graph
from app.services import ServiceModel
from app.share import ShareGrant
from core import settings
from core.database import NativePostgresError, run_postgres_command
from core.native_runtime import NATIVE_RUNTIME_BINARY
from core.storage import file_path, register_file
from core.team import TeamModel
from core.user import UserModel


async def _attest(definition_id):
    raw = await run_postgres_command(NATIVE_RUNTIME_BINARY, "process-attest-legacy-definition-source",
                                     {"definition_id": definition_id}, timeout=15)
    receipt = json.loads(raw)
    assert set(receipt) == {"proof_sha256"}
    return receipt["proof_sha256"]


def _utc(value):
    return value.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ") if value else None


def _body(record, content):
    return {"resource_id": record.resource_id, "file_id": str(record.file_id) if record.file_id else None,
            "content": content, "content_sha256": sha256(content.encode()).hexdigest()}


async def _legacy_digest(document, revision_rows, grant_rows):
    legacy = await legacy_process_snapshot(document.id)
    grants = []
    for grant in sorted(grant_rows, key=lambda row: str(row.id)):
        ownership = {key: getattr(grant, key) for key in ("agent_id", "user_id", "team_id")}
        actual = next(item for item in legacy["grants"] if any(
            item.get(key) == value for key, value in ownership.items() if value is not None))
        grants.append({"id": str(grant.id), **ownership, "can_write": actual["can_write"]})
    revisions = [{"id": str(actual["id"]), "revision": actual["revision"],
                   "body": _body(row, actual["content"]), "author_agent_id": actual["author_agent_id"],
                   "created_at": _utc(actual["created_at"])}
                 for row, actual in zip(revision_rows, legacy["revisions"], strict=True)]
    data = {"id": str(document.id), "title": legacy["title"], "body": _body(document, legacy["content"]),
            "revision": legacy["revision"], "lock_version": legacy["lock_version"],
            "owner_agent_id": legacy["owner_agent_id"], "owner_user_id": legacy["owner_user_id"],
            "deleted_at": _utc(legacy["deleted_at"]),
            "sharing": {"share_id": str(document.share_id), "revision": document.share.revision,
                        "global_access": legacy["global_access"], "group_access": legacy["group_access"], "grants": grants},
            "revisions": revisions}
    return sha256(json.dumps(data, ensure_ascii=False, separators=(",", ":")).encode()).hexdigest()


@pytest.mark.asyncio
@pytest.mark.parametrize("managed", [False, True])
async def test_attestation_matches_legacy_bpmn_bytes_history_and_direct_grants_without_writes(
        dbadmin_db, managed, monkeypatch, request):
    db = dbadmin_db
    title = Title(label="Synthetic BPMN source", gender="X")
    owner = UserModel(email="synthetic-process-source-owner@example.test", hashed_password="unused")
    human_recipient = UserModel(email="synthetic-process-source-reader@example.test", hashed_password="unused")
    agent = Agent(user=owner, title=title, code="synthetic-bpmn-evidence", first_name="Synthetic", last_name="Reader")
    team = TeamModel(name="Synthetic process authors")
    db.add_all([agent, human_recipient, team])
    await db.flush()
    body = to_bpmn(graph("Révision active synthétique"), "synthetic_legacy_evidence")
    version_one = to_bpmn(graph("Première révision synthétique"), "synthetic_legacy_evidence")
    active_pointer = str(uuid4())
    managed_file = None
    if managed:
        # The isolated pytest root normally only exists in Python settings.
        # Exercise the already-mounted ephemeral native store from both runtimes.
        monkeypatch.setattr(type(settings), "GALARIS_FILE_ROOT", "/data/files")
        managed_file = uuid4()
        path = file_path(managed_file)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(body.encode())
        request.addfinalizer(lambda: path.unlink(missing_ok=True))
        await register_file(managed_file, name="synthetic.bpmn", media_type="application/bpmn+xml")
    physical = {"file_id": managed_file, "storage_kind": "file" if managed else "text"}
    format_fields = {"provider_code": "native", "media_type": "application/bpmn+xml", "content_type": "text"}
    source = Document(owner_agent_id=agent.id, title="Définition synthétique", document_format="process",
        resource_id=active_pointer, content=None if managed else body, revision=2, lock_version=8, **format_fields,
        **physical, size_bytes=len(body.encode()), content_hash=sha256(body.encode()).hexdigest(),
        deleted_at=datetime(2024, 3, 10, 4, 23, 12, 405, tzinfo=timezone.utc) if managed else None)
    db.add(source)
    await db.flush()
    source.global_access, source.group_access, source.share.revision = 1, 2, 4
    revisions = [DocumentRevision(document_id=source.id, revision=1, title=source.title, resource_id=str(uuid4()),
                    content=version_one, content_hash=sha256(version_one.encode()).hexdigest(), author_agent_id=agent.id,
                    created_at=datetime(2024, 3, 8, 5, 37, 10, 1207, tzinfo=timezone.utc), **format_fields),
                 # A shared historical pointer resolves the current Document tier first.
                 DocumentRevision(document_id=source.id, revision=2, title=source.title, resource_id=active_pointer,
                    content=None if managed else "static stale revision pointer value", **physical,
                    content_hash=sha256(body.encode()).hexdigest(), author_agent_id=agent.id, **format_fields)]
    grants = [ShareGrant(share_id=source.share_id, agent_id=agent.id, can_write=False),
              ShareGrant(share_id=source.share_id, user_id=human_recipient.id, can_write=True),
              ShareGrant(share_id=source.share_id, team_id=team.id, can_write=False)]
    service_id = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "galaris"))
    definition = ProcessDefinition(service_id=service_id, code="synthetic_legacy_evidence", document_id=source.id,
        engine_process_id="synthetic_legacy_evidence", label="Synthetic Process binding")
    db.add_all([definition, *revisions, *grants])
    await db.commit()

    async def versions():
        return (await db.execute(text("""
            SELECT d.id::text, d.xmin::text FROM public.documents d WHERE d.id=:source
            UNION ALL SELECT r.id::text, r.xmin::text FROM public.document_revisions r WHERE r.document_id=:source
            UNION ALL SELECT s.id::text, s.xmin::text FROM public.share_configs s WHERE s.id=:share
            UNION ALL SELECT g.id::text, g.xmin::text FROM public.share_grants g WHERE g.share_id=:share
            UNION ALL SELECT p.id::text, p.xmin::text FROM public.process_definitions p WHERE p.id=:process
            ORDER BY 1
        """), {"source": source.id, "share": source.share_id, "process": definition.id})).all()

    before = await versions()
    expected = await _legacy_digest(source, revisions, grants)
    await db.commit()  # Release the Python export's source lock before the independent native reader.
    assert await _attest(definition.id) == await _attest(definition.id) == expected
    assert await versions() == before
    grants[0].can_write = True
    await db.commit()
    updated = await _legacy_digest(source, revisions, grants)
    await db.commit()
    assert expected != updated and await _attest(definition.id) == updated

    revisions[1].provider_code = "external-synthetic"
    await db.commit()
    with pytest.raises(NativePostgresError, match="never downloads external revisions"):
        await _attest(definition.id)
    definition.document_id = None
    await db.commit()
    with pytest.raises(NativePostgresError, match="no legacy BPMN source binding"):
        await _attest(definition.id)
