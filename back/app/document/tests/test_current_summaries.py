"""The native Document repair publishes eligibility for the existing Dream owner."""

import base64
import json
import re
from datetime import datetime, timedelta, timezone
from hashlib import sha256
from io import BytesIO
from uuid import uuid4
from zipfile import ZipFile

import pytest
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from sqlalchemy import select

from app.document import Document, DocumentRevision, resource_service
from app.document.data.models import Dataset
from app.document.resource_summaries import normalized_content
from app.document.schemas import DocumentPayload, DocumentUpdate
from app.document.tests.test_dataset_current_summaries import _policy
from app.memory.tests.conftest import committed_agents as committed_agents
from app.memory.tests.conftest import memory_storage as memory_storage
from app.plugin.models import PluginEvent, PluginRelease
from app.plugin.tests.test_native_document_plugin import _release
from core.database import run_postgres_command
from core.database.native import NativePostgresError
from core.dbadmin import DbAdminRegistry
from core.dbadmin.datasource import DbAdminNativeReconciler
from core.native_runtime import RuntimeFeature, runtime_binary
from core.settings import settings
from core.storage import StoredFile, file_key
from modules import load_dbadmin_contributions
from plugins.sample.package import build
from tests.native_storage import native_storage_mounts as native_storage_mounts


KEY = "app.document.current_summaries"
NUMERIC_BUILD = re.fullmatch(r"(?:0|[1-9][0-9]{0,8})(?:\.(?:0|[1-9][0-9]{0,8})){2}", settings.APP_VERSION)


async def _reconcile(*, publisher_key=None):
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    environment = {"APP_ENV": settings.APP_ENV,
                   "PLUGIN_TRUSTED_PUBLISHERS": json.dumps({"native": publisher_key} if publisher_key else {}),
                   "PLUGIN_EXECUTABLE_PUBLISHERS": json.dumps(["native"] if publisher_key else [])}
    output = await run_postgres_command(binary, "dbadmin-run-native-data", {"key": KEY}, timeout=30,
                                        protected_environment=environment)
    assert json.loads(output.splitlines()[-1]) == {"kind": "reconciler"}


def _document(owner, content, *, code="text", **fields):
    source = content.encode()
    return Document(owner_agent_id=owner.id, title="Synthetic Document summary", document_format=code,
                    provider_code="native", resource_id=str(uuid4()), content=content, content_hash=sha256(source).hexdigest(),
                    size_bytes=len(source), search_text="Not the authoritative source", **fields)


def _witness(item):
    return (item.id, item.share_id, item.owner_agent_id, item.content, item.content_hash, item.file_id,
            item.resource_id, item.revision, item.summary_content, item.summary_content_hash,
            item.summary_resource_id, item.summary_generated, item.summary_source_text, item.keywords)


def _receipt(item):
    return (item.summary_pending, item.lock_version, item.updated_at)


@pytest.mark.asyncio
async def test_compiled_current_summaries_use_source_content_and_preserve_manual_edits(
    dbadmin_db, committed_agents, memory_storage,
):
    db = dbadmin_db
    owner, peer = committed_agents
    registry = DbAdminRegistry()
    load_dbadmin_contributions(registry)
    reconciler = next(item for item in registry.reconcilers if item.key == KEY)
    assert isinstance(reconciler, DbAdminNativeReconciler) and reconciler.required
    assert reconciler.depends_on == ("core.params.declarations", "core.storage.disk_identity")
    await _policy(db, 1000, 100)
    source = "<p>" + "é" * 1001 + "\ufffe</p>"
    pending = _document(owner, source, summary_pending=False,
                        created_at=datetime.now(timezone.utc) - timedelta(minutes=10))
    minimum = _document(owner, "<p>" + "é" * 1000 + "</p>", summary_pending=True)
    authored = _document(owner, source, summary_content="<p>Keep this <em>edited</em> summary</p>",
                         summary_pending=True, keywords=["editorial"])
    baseline = "é" * 1200
    existing = {"summary_generated": True, "summary_source_text": baseline, "summary_content": "<p>Existing</p>"}
    smaller = _document(owner, f"<p>{'é' * 1101}{'京' * 99}</p>", summary_pending=True, **existing)
    changed = _document(owner, f"<p>{'é' * 1100}{'京' * 100}</p>", summary_pending=False, **existing)
    descendant, first, last = "Descendant " * 20, "First " * 30, "Last " * 32
    card = ("&lt;blockquote class=&quot;galaris-link-card&quot;&gt;"
            "&lt;p&gt;Card metadata&lt;/p&gt;&lt;/blockquote&gt;")
    branch_body = (f'<p>visible <em><a href="https://example.test/branch" data-resource-mode="link" '
                   f'data-resource-card="{card}" data-resource-size="640x360">editorial</a></em></p>')
    map_snapshot = {"version": 1, "nodes": [
        {"id": "descendant", "parent": "first", "title": descendant},
        {"id": "b", "parent": None, "title": "Root", "value": "a", "note": "n" * 1300,
         "body_html": branch_body, "link": "https://example.test/hidden"},
        {"id": "first", "parent": "b", "title": first},
        {"id": "last", "parent": "b", "title": last},
    ], "connectors": [{"source": "first", "target": "last", "label": "cross-link"}]}
    mindmap_baseline = f"Root a {'n' * 1300} visible editorial {first}{descendant}{last}cross-link"
    mindmap = _document(owner, json.dumps(map_snapshot), code="mindmap", media_type="application/json",
        summary_content="<p>Existing Mindmap summary</p>", summary_generated=True,
        summary_source_text=mindmap_baseline, summary_pending=True)
    assert await normalized_content(mindmap) == mindmap_baseline
    archived = _document(owner, source, deleted_at=datetime.now(timezone.utc), summary_pending=False)
    unadmitted = _document(owner, source, code="native.not-admitted", summary_pending=True)
    data = Dataset(owner_agent_id=owner.id, title="Dataset owns this source", content=json.dumps("d" * 1200),
                   summary_pending=False)
    repair = ((pending, True), (minimum, False), (authored, False), (smaller, False), (changed, True), (mindmap, False))
    preserved = (archived, unadmitted, data)
    rows = tuple(item for item, _ in repair) + preserved
    db.add_all(rows)
    await db.commit()
    before = {item.id: (_witness(item), _receipt(item)) for item in rows}

    await _reconcile()
    after = {}
    for item, eligibility in repair:
        await db.refresh(item)
        assert _witness(item) == before[item.id][0]
        assert item.lock_version == before[item.id][1][1] + 1 and item.summary_pending is eligibility
        after[item.id] = _receipt(item)
        assert await db.scalar(select(DocumentRevision.id).where(DocumentRevision.document_id == item.id)) is None
    for untouched in preserved:
        # A normal ORM select may exclude an archived row. Check its stored receipt explicitly.
        statement = select(Document.summary_pending, Document.lock_version, Document.updated_at).where(Document.id == untouched.id)
        result = (await db.execute(statement.execution_options(include_historized=True))).one()
        assert tuple(result) == before[untouched.id][1]

    await _reconcile()
    for item, _ in repair:
        await db.refresh(item)
        assert _receipt(item) == after[item.id]

    from app.dream.mechanisms.resource_summaries import document_summary_mechanism
    claim = await document_summary_mechanism.claim_one()
    assert claim is not None and claim.subject_id == f"{pending.id}:{pending.lock_version}"
    edit = DocumentUpdate(payload=DocumentPayload(text="<p>Summary written by the owner</p>"),
                          expected_lock_version=pending.lock_version)
    with pytest.raises(resource_service.DocumentPermissionError):
        await resource_service.update_summary(pending.id, edit, actor_agent_id=peer.id)
    await resource_service.update_summary(pending.id, edit, actor_agent_id=owner.id)
    assert await document_summary_mechanism.apply(claim, {"description": "Late generated output", "keywords": ["late"]}) == 0
    await db.refresh(pending)
    assert pending.summary_content == "<p>Summary written by the owner</p>"
    assert not pending.summary_pending and not pending.summary_generated


@pytest.mark.asyncio
async def test_invalid_mindmap_rolls_back_earlier_repair_and_can_resume(dbadmin_db, committed_agents):
    db = dbadmin_db
    owner, _ = committed_agents
    first, last = sorted((uuid4(), uuid4()))
    source = "<p>" + "earlier valid source " * 70 + "</p>"
    good = _document(owner, source, id=first)
    broken = _document(owner, '{"synthetic marker": "unparseable shape"}', id=last,
                       code="mindmap", media_type="application/json")
    db.add_all([good, broken])
    await db.commit()
    before = _receipt(good), _receipt(broken)
    with pytest.raises(NativePostgresError, match="summary source is not a valid Mindmap") as rejected:
        await _reconcile()
    assert "synthetic marker" not in str(rejected.value)
    for item, original in zip((good, broken), before, strict=True):
        await db.refresh(item)
        assert _receipt(item) == original

    snapshot = {"version": 1, "nodes": [{"id": "root", "parent": None, "title": "root", "note": "valid branch " * 100}]}
    broken.content = json.dumps(snapshot)
    broken.content_hash = sha256(broken.content.encode()).hexdigest()
    broken.size_bytes = len(broken.content.encode())
    await db.commit()
    await _reconcile()
    for item in (good, broken):
        await db.refresh(item)
        assert item.summary_pending and not item.summary_generated and item.summary_content == ""


def _png_release(root, signing_key):
    code = "native.synthetic-drawing"
    label = {"fr": "Dessin synthétique", "en": "Synthetic drawing"}
    (root / "backend").mkdir(parents=True)
    (root / "frontend").mkdir()
    (root / "backend" / f"{code}.json").write_text('{"codec":"png"}')
    (root / "frontend" / f"{code}.mjs").write_text("export function createFormat() { return { version: 1 }; }")
    (root / "manifest.json").write_text(json.dumps({
        "format_version": 3, "code": code, "version": "1.0.0", "label": label, "description": label,
        "minimum_galaris_version": "0.0.0", "maximum_galaris_version_exclusive": "999.0.0",
        "contributions": [{"family": "document_format", "code": code, "label": label,
                           "contract_version": 2, "version": 1}],
    }))
    archive = build(root, signing_key)
    with ZipFile(BytesIO(archive)) as files:
        manifest = files.read("manifest.json").decode()
    return PluginRelease(code=code, version="1.0.0", signer=sha256(signing_key.public_key().public_bytes_raw()).hexdigest(),
                         digest=sha256(archive).hexdigest(), manifest=manifest, presets="[]", archive=archive,
                         installed=True, active=True)


@pytest.mark.skipif(NUMERIC_BUILD is None, reason="signed Document admission requires numeric packaged host build metadata")
@pytest.mark.asyncio
async def test_signed_wasm_and_png_use_the_exact_live_release_and_bound_file(
    dbadmin_db, committed_agents, native_storage_mounts, tmp_path,
):
    db = dbadmin_db
    owner, _ = committed_agents
    await _policy(db, 1000, 100)
    signing_key = Ed25519PrivateKey.generate()
    trusted = signing_key.public_key().public_bytes_raw().hex()
    note = _release(tmp_path / "note", signing_key, 1)
    note.active = True
    png = _png_release(tmp_path / "png", signing_key)
    unqualified = _release(tmp_path / "no-proof", signing_key, 1, code="native.no-activation-proof")
    unqualified.active = True
    db.add_all([note, png, unqualified])
    await db.flush()
    user_id = owner.user_id
    assert user_id is not None
    db.add_all([PluginEvent(release_id=release.id, user_id=user_id, operation="activated", forced=False)
                for release in (note, png)])

    def document(release, name, mime, body, pending, *, format_version=1):
        file_id = uuid4()
        storage_key = file_key(file_id)
        path = native_storage_mounts.managed / storage_key
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(body)
        digest = sha256(body).hexdigest()
        db.add(StoredFile(id=file_id, name=name, media_type=mime, size_bytes=len(body), sha256=digest, storage_key=storage_key))
        return Document(owner_agent_id=owner.id, title=f"Synthetic {name}", document_format=release.code,
            provider_code="native", storage_kind="file", content_type="binary", content=None, file_id=file_id,
            resource_id=str(file_id), content_hash=digest, size_bytes=len(body), media_type=mime, format_version=format_version,
            summary_pending=pending, search_text="X" * 2000)

    note_body = b"NOTE\x01\xff" + ("Texte extrait du codec signé. " * 70).encode()
    png_body = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGNgAAIAAAUAAen63NgAAAAASUVORK5CYII=")
    admitted = document(note, "note.native-note", "application/x-native-note", note_body, False)
    drawing = document(png, "drawing.png", "image/png", png_body, True)
    untouched = document(unqualified, "not-qualified.native-note", "application/x-native-note", note_body, False)
    unavailable = document(note, "historical.native-note", "application/x-native-note",
                           b"NOTE\x01\xffshort historical note", True, format_version=2)
    rows = (admitted, drawing, untouched, unavailable)
    db.add_all(rows)
    await db.commit()
    identities = {item.id: (_witness(item), _receipt(item)) for item in rows}
    await _reconcile()  # Active rows alone do not authorize a publisher.
    for item in rows:
        await db.refresh(item)
        assert _receipt(item) == identities[item.id][1]

    await _reconcile(publisher_key=trusted)
    for item, expected in ((admitted, True), (drawing, False), (untouched, False), (unavailable, True)):
        await db.refresh(item)
        assert item.summary_pending is expected and _witness(item) == identities[item.id][0]
        assert item.lock_version == identities[item.id][1][1] + int(item in (admitted, drawing))

    note.active = False
    note.revoked = True
    admitted.summary_pending = False
    await db.commit()
    await db.refresh(admitted)
    after_revoke = _receipt(admitted)
    # Revocation must prevent a new read of its now unavailable physical file.
    file_id = admitted.file_id
    assert file_id is not None
    (native_storage_mounts.managed / file_key(file_id)).unlink()
    await _reconcile(publisher_key=trusted)
    await db.refresh(admitted)
    assert _receipt(admitted) == after_revoke and _witness(admitted) == identities[admitted.id][0]
