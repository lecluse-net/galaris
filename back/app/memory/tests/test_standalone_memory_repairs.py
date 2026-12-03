"""Verify native startup and recovery on disposable real Memory mounts."""

import asyncio
import json
import os
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from hashlib import sha256
from html import escape
from pathlib import Path
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import select, text, update

from app.memory import MessengerContactObservation, associate_memory_url, observe_messenger_contact
from app.memory.models import MemoryContactIdentity, MemoryItem, MemoryRevision
from core.native_runtime import RuntimeFeature, runtime_binary
from core.settings import settings
from core.user import UserModel
from core.util import visible_text
from tests.native_storage import native_storage_mounts as native_storage_mounts


@asynccontextmanager
async def _boot() -> AsyncIterator[tuple[str | None, dict, bytes]]:
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    process = await asyncio.create_subprocess_exec(binary, "serve-native-http", "--bootstrap-compiled", "127.0.0.1:0",
        env={**os.environ, "PATH": "/nonexistent", "POSTGRES_DB": settings.POSTGRES_DB},
        stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.PIPE)
    ready = False
    try:
        assert process.stderr is not None
        receipt: dict = {}
        diagnostics: list[bytes] = []
        address = None
        async with asyncio.timeout(90):
            while line := await process.stderr.readline():
                diagnostics.append(line)
                if line.startswith(b"Native DbAdmin bootstrap "):
                    receipt = json.loads(line.removeprefix(b"Native DbAdmin bootstrap "))
                if line.startswith(b"Native HTTP listening on "):
                    address = line.removeprefix(b"Native HTTP listening on ").strip().decode("ascii")
                    ready = True
                    break
            if not ready:
                assert await process.wait() == 1, b"".join(diagnostics)
        yield address, receipt, b"".join(diagnostics)
    finally:
        if process.returncode is None:
            process.terminate()
        try:
            _, stderr = await asyncio.wait_for(process.communicate(), 10)
            if ready:
                assert process.returncode == 0, stderr
        finally:
            if process.returncode is None:
                process.kill()
                await process.wait()


def _stored_text(root: Path, pointer: str, content: str, *, managed: bool) -> Path:
    directory = root / pointer[:2]
    if managed:
        directory /= pointer[2:4]
    directory.mkdir(parents=True, exist_ok=True)
    target = directory / pointer
    with target.open("xb") as stream:
        stream.write(content.encode())
    return target


def _item(owner: int, identity: UUID, pointer: str, body: str, *, catalogue: bool = False) -> MemoryItem:
    return MemoryItem(id=identity, owner_agent_id=owner, node_kind="file" if catalogue else "memory",
        search_title="Synthetic retained catalogue note" if catalogue else "Synthetic retained editorial note",
        memory_provider_code="native", memory_resource_id=pointer, memory_content=None,
        memory_content_type="text", memory_media_type="text/html", memory_content_profile_version=1,
        memory_content_hash=sha256(body.encode()).hexdigest(), memory_size_bytes=len(body.encode()),
        visibility="private", source_managed=catalogue, deletion_protected=catalogue,
        managed_source_kind="file_catalogue" if catalogue else None,
        managed_source_ref=str(identity) if catalogue else None,
        metadata_={"catalogue_editable": True} if catalogue else {}, search_text="Prior search representation")


async def _versions(db, identities):
    return (await db.execute(text("""
        SELECT 'item', id::text, xmin::text FROM public.memory_items WHERE id=ANY(:ids)
        UNION ALL
        SELECT 'revision', id::text, xmin::text FROM public.memory_revisions WHERE item_id=ANY(:ids)
        UNION ALL
        SELECT 'identity', id::text, xmin::text FROM public.memory_contact_identities WHERE contact_item_id=ANY(:ids)
        ORDER BY 1,2
    """), {"ids": identities})).all()


@pytest.mark.asyncio
async def test_standalone_memory_repairs_resume_from_the_admitted_native_mounts(
    dbadmin_db, committed_agents, native_storage_mounts,
):
    db = dbadmin_db
    owner, _ = committed_agents
    owner_id = owner.id
    uri = "synthetic-share://reports/edited.html"
    descriptor = json.dumps({"uri": uri, "name": "edited.html", "media_type": "text/html",
        "size": 81, "modified_at": None, "revision": None, "checksum": None, "etag": None})
    note = "<p>Synthetic <strong>authored catalogue note</strong></p>"
    legacy_body = f"<p>{escape(descriptor)}</p>{note}"
    managed_body = "<p>Synthetic managed <em>source</em> &amp; text</p>"
    legacy_ref, managed_ref = str(uuid4()), str(uuid4())
    legacy_path = _stored_text(native_storage_mounts.memory, legacy_ref, legacy_body, managed=False)
    # This file exists but cannot authorize a different payload. The earlier
    # legacy row must not be partially indexed when the late row is rejected.
    managed_path = _stored_text(native_storage_mounts.managed, managed_ref, "<p>Synthetic wrong managed bytes</p>", managed=True)
    catalogue = _item(owner_id, UUID(int=1), legacy_ref, legacy_body, catalogue=True)
    editorial = _item(owner_id, UUID(int=2), managed_ref, managed_body)
    db.add_all((catalogue, editorial))
    await db.flush()
    await associate_memory_url(catalogue.id, uri)

    person = UserModel(email=f"synthetic-bootstrap-contact-{uuid4().hex}@example.test", hashed_password="unused", is_active=True)
    db.add(person)
    await db.flush()
    contact_id = await observe_messenger_contact(MessengerContactObservation(
        owner_id, "internal", f"user:{person.id}", "Synthetic bootstrap contact", person.id,
    ))
    duplicate = MemoryContactIdentity(owner_agent_id=owner_id, contact_item_id=contact_id,
        identity_kind="messenger", namespace="internal", external_id=f"user:{person.id}")
    db.add(duplicate)
    obsolete = "<p>Synthetic obsolete contact body</p>"
    await db.execute(update(MemoryItem).where(MemoryItem.id == contact_id).values(
        memory_content=obsolete, memory_media_type="text/html", memory_content_profile_version=1))
    await db.execute(update(MemoryRevision).where(MemoryRevision.item_id == contact_id).values(
        content=obsolete, media_type="text/html", content_profile_version=1))
    await db.commit()
    duplicate_id = duplicate.id
    original_rows = await _versions(db, [catalogue.id, editorial.id])
    await db.commit()

    async with _boot() as (address, receipt, diagnostics):
        assert address is None and not receipt
        assert b"app.memory.editorial_text" in diagnostics and b"does not match the recorded content hash" in diagnostics
        assert managed_ref.encode() not in diagnostics and managed_body.encode() not in diagnostics

    assert await _versions(db, [catalogue.id, editorial.id]) == original_rows
    # Contacts are an earlier independent transaction, so successful repairs
    # remain committed rather than being repeated after an editorial failure.
    contact = await db.get(MemoryItem, contact_id, populate_existing=True)
    assert contact is not None and contact.content is None and contact.media_type == "application/json"
    assert await db.get(MemoryContactIdentity, duplicate_id, populate_existing=True) is None
    assert not list(await db.scalars(select(MemoryRevision.id).where(
        MemoryRevision.item_id == contact_id, MemoryRevision.content.is_not(None),
    )))
    canonical = await db.scalar(select(MemoryContactIdentity.id).where(
        MemoryContactIdentity.contact_item_id == contact_id, MemoryContactIdentity.identity_kind == "galaris_user",
    ))
    assert canonical is not None
    contact_versions = await _versions(db, [contact_id])
    await db.commit()

    managed_path.write_bytes(managed_body.encode())
    async with _boot() as (address, receipt, diagnostics):
        assert address is not None and receipt["schema"] == "current", diagnostics
        keys = [entry["key"] for entry in receipt["compiled_data"]]
        assert keys.index("app.memory.source_projections") < keys.index("app.memory.internal_user_identities")
        assert keys.index("app.memory.source_projections") < keys.index("app.memory.live_contacts")
        assert keys.index("app.memory.live_contacts") < keys.index("app.memory.editorial_text") < keys.index("app.memory.catalogue_descriptions")
        async with httpx.AsyncClient(base_url=f"http://{address}", timeout=5, trust_env=False) as client:
            assert (await client.get("/api/health/ready")).status_code == 200

    await db.refresh(catalogue)
    await db.refresh(editorial)
    assert (catalogue.owner_agent_id, catalogue.visibility, catalogue.managed_source_ref) == (owner_id, "private", str(catalogue.id))
    assert catalogue.content == note and catalogue.search_text == f"{visible_text(note)}\n{uri}"
    assert catalogue.resource_id != legacy_ref and catalogue.revision == 2
    assert editorial.content is None and editorial.search_text == visible_text(managed_body)
    assert editorial.resource_id == managed_ref and editorial.revision == 1
    history = await db.scalar(select(MemoryRevision).where(MemoryRevision.item_id == catalogue.id, MemoryRevision.revision == 1))
    assert history is not None and history.content == legacy_body and history.resource_id == legacy_ref
    assert legacy_path.read_bytes() == legacy_body.encode() and managed_path.read_bytes() == managed_body.encode()
    assert await _versions(db, [contact_id]) == contact_versions
    completed = await _versions(db, [contact_id, catalogue.id, editorial.id])
    await db.commit()

    async with _boot() as (address, receipt, diagnostics):
        assert address is not None and receipt["schema"] == "current", diagnostics
    assert await _versions(db, [contact_id, catalogue.id, editorial.id]) == completed
