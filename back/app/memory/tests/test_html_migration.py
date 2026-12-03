from hashlib import sha256
import json
from uuid import uuid4

import pytest
from sqlalchemy import select

from core.dbadmin import SchemaTransitionSet
from app.memory import service
from app.memory.html_migration import (
    convert_html_batch,
    html_conversion_complete,
    needs_html_conversion,
)
from app.memory.models import MemoryItem, MemoryRevision
from app.memory.schemas import MemoryItemCreate, MemoryPayload
from core.storage import get_storage
from tests.native_storage import native_storage_mounts as native_storage_mounts


def test_html_action_is_triggered_only_by_its_owned_schema_delta():
    assert not needs_html_conversion(SchemaTransitionSet())
    assert not needs_html_conversion(
        SchemaTransitionSet(added_columns=frozenset({"skills.content"}))
    )
    assert needs_html_conversion(
        SchemaTransitionSet(added_columns=frozenset({"memory_items.content_profile_version"}))
    )


@pytest.mark.asyncio
async def test_conversion_preserves_source_revision_acl_and_replays(db, agents, memory_storage):
    owner, _ = agents
    item, _ = await service.create_item(
        MemoryItemCreate(
            owner_agent_id=owner.id, title="Legacy", payload=MemoryPayload(text="Initial")
        )
    )
    provider = get_storage(item.provider_code)
    source = "# Titre\n\nDu **texte** et `<p>`."
    source_resource = await provider.create(source.encode())
    item.resource_id = source_resource
    item.content = None
    item.media_type = "text/markdown"
    item.content_profile_version = None
    initial = await db.scalar(
        select(MemoryRevision).where(
            MemoryRevision.item_id == item.id, MemoryRevision.revision == 1
        )
    )
    initial.resource_id = source_resource
    initial.content = None
    initial.media_type = "text/markdown"
    initial.content_profile_version = None
    await db.flush()
    transitions = SchemaTransitionSet()
    await convert_html_batch(db, transitions)
    assert await html_conversion_complete(db, transitions)
    assert item.revision == 2
    assert item.owner_agent_id == owner.id
    assert item.media_type == "text/html"
    assert await provider.read(source_resource) == source.encode()
    converted_resource = item.resource_id
    assert b"<strong>texte</strong>" in await provider.read(converted_resource)
    await convert_html_batch(db, transitions)
    assert item.revision == 2
    assert item.resource_id == converted_resource
    assert initial.media_type == "text/markdown"


@pytest.mark.asyncio
async def test_native_resources_are_excluded_and_legacy_images_reported(db, agents, memory_storage):
    owner, _ = agents
    native, _ = await service.create_item(
        MemoryItemCreate(
            owner_agent_id=owner.id,
            title="JSON",
            content_type="json",
            media_type="application/json",
            payload=MemoryPayload(text='{"native": true}'),
        )
    )
    item, _ = await service.create_item(
        MemoryItemCreate(
            owner_agent_id=owner.id, title="Legacy image", payload=MemoryPayload(text=str(uuid4()))
        )
    )
    item.resource_id = await get_storage(item.provider_code).create(
        b"![Remote](https://example.invalid/image.png)"
    )
    item.content = None
    item.media_type = "text/markdown"
    item.content_profile_version = None
    await db.flush()
    await convert_html_batch(db, SchemaTransitionSet())
    assert not await html_conversion_complete(db, SchemaTransitionSet())
    assert item.media_type == "text/markdown"
    assert item.revision == 1
    assert native.media_type == "application/json"
    assert native.revision == 1


@pytest.mark.asyncio
async def test_native_html_text_rebuild_preserves_body_revisions_and_orphan_references(dbadmin_db, committed_agents):
    from app.memory.semantic_index import semantic_fingerprint
    from core.database import run_postgres_command
    from core.dbadmin import DbAdminRegistry
    from core.dbadmin.datasource import DbAdminNativeReconciler
    from core.native_runtime import RuntimeFeature, runtime_binary
    from modules import load_dbadmin_contributions

    db = dbadmin_db
    body = "<p>Synthèse éditoriale &amp; mémoire</p>"
    common = dict(owner_agent_id=committed_agents[0].id, memory_provider_code="native",
        memory_content_type="text", memory_media_type="text/html", memory_content_profile_version=1,
        memory_content_hash=sha256(body.encode()).hexdigest(), memory_size_bytes=len(body.encode()), search_text="")
    reference = MemoryItem(id=uuid4(), node_kind="document", memory_resource_id="", memory_content=None,
        search_title="Synthetic retained reference", **common)
    private = MemoryItem(id=uuid4(), node_kind="memory", memory_resource_id=str(uuid4()),
        memory_content=body, search_title="  Synthèse privée  ", keywords=[" été ", "mémoire"], **common)
    db.add_all([reference, private])
    await db.commit()
    before = private.resource_id, private.revision, private.lock_version, private.updated_at
    expected_hash = semantic_fingerprint(private)
    registry = DbAdminRegistry()
    load_dbadmin_contributions(registry)
    reconciler = next(entry for entry in registry.reconcilers if entry.key == "app.memory.editorial_text")
    assert isinstance(reconciler, DbAdminNativeReconciler)
    assert reconciler.depends_on == ("app.memory.source_projections", "app.memory.live_contacts")

    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    for _ in range(2):
        output = await run_postgres_command(binary, "dbadmin-run-native-data", {"key": reconciler.key}, timeout=20)
        assert json.loads(output.splitlines()[-1]) == {"kind": "reconciler"}
        await db.refresh(private)
        await db.refresh(reference)
        assert private.search_text == "Synthèse éditoriale & mémoire"
        assert private.metadata_["html_text_version"] == 1
        assert private.semantic_fingerprint == expected_hash
        assert (private.resource_id, private.revision, private.lock_version, private.updated_at) == (
            before[0], before[1], before[2] + 1, before[3],
        )
        assert private.content == body
        assert not await db.scalar(select(MemoryRevision.id).where(MemoryRevision.item_id == private.id))
        assert reference.memory_content is None and reference.memory_resource_id == ""
        assert "html_text_version" not in reference.metadata_


def _editorial_row(owner_id, identifier, resource, source, *, inline=None, provider="native"):
    return MemoryItem(
        id=identifier, owner_agent_id=owner_id, node_kind="memory",
        memory_provider_code=provider, memory_resource_id=resource, memory_content=inline,
        memory_content_type="text", memory_media_type="text/html", memory_content_profile_version=1,
        memory_content_hash=sha256(source.encode()).hexdigest(), memory_size_bytes=len(source.encode()),
        search_title="Synthetic old Memory", search_text="Prior search representation",
    )


def _retained_revision(item, version, resource, source):
    return MemoryRevision(
        item_id=item.id, revision=version, provider_code="native", resource_id=resource, content=source,
        content_hash=sha256(source.encode()).hexdigest(), content_type="text", media_type="text/html",
        content_profile_version=1, title="Synthetic archived Memory",
    )


async def _run_native_projection():
    from core.database import run_postgres_command
    from core.native_runtime import RuntimeFeature, runtime_binary

    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    return await run_postgres_command(binary, "dbadmin-run-native-data", {"key": "app.memory.editorial_text"}, timeout=20)


@pytest.mark.asyncio
@pytest.mark.parametrize("storage", ["revision", "legacy", "managed"])
async def test_native_html_text_uses_its_own_historical_source(dbadmin_db, committed_agents, native_storage_mounts, storage):
    from core.util import visible_text

    db = dbadmin_db
    owner, _ = committed_agents
    body = ('<p>First &amp; second <a href="https://example.test/hidden">visible label</a></p>'
            '<ol start="4"><li>First point</li><li>Second point</li></ol>'
            '<pre><code class="language-html">&lt;aside&gt;\n  literal</code></pre>')
    resource = str(uuid4())
    item = _editorial_row(owner.id, uuid4(), resource, body)
    db.add(item)
    await db.flush()
    retained = None
    if storage == "revision":
        # Identical bytes can legitimately be retained by two revisions of the same item.
        db.add_all([_retained_revision(item, 1, resource, body), _retained_revision(item, 2, resource, body)])
    else:
        root = native_storage_mounts.memory if storage == "legacy" else native_storage_mounts.managed
        prefix = root / resource[:2]
        if storage == "managed":
            prefix /= resource[2:4]
        prefix.mkdir(parents=True, exist_ok=True)
        retained = prefix / resource
        retained.write_bytes(body.encode())
    await db.commit()
    revision, lock_version = item.revision, item.lock_version

    await _run_native_projection()
    await _run_native_projection()
    await db.refresh(item)
    assert item.search_text == visible_text(body)
    assert "https://example.test/hidden" not in item.search_text
    assert (item.memory_content, item.resource_id, item.revision, item.lock_version) == (None, resource, revision, lock_version + 1)
    history = await db.scalars(select(MemoryRevision.content).where(MemoryRevision.item_id == item.id))
    assert history.all() == ([body, body] if storage == "revision" else [])
    if retained is not None:
        assert retained.read_bytes() == body.encode()


@pytest.mark.asyncio
@pytest.mark.parametrize(("blocked_source", "reason"), [
    ("foreign_history", "Stored text resource is missing"),
    ("divergent_history", "contradictory historical bytes"),
    ("hash", "does not match the recorded content hash"),
    ("provider", "not owned by native storage"),
])
async def test_native_html_text_refuses_unproven_bytes_without_partial_projection(
    dbadmin_db, committed_agents, blocked_source, reason,
):
    from core.database.native import NativePostgresError

    db = dbadmin_db
    owner, other_owner = committed_agents
    first, blocked = sorted((uuid4(), uuid4()))
    body = "<p>Synthetic editorial source</p>"
    alternate = "<p>Synthetic contradictory source</p>"
    good = _editorial_row(owner.id, first, str(uuid4()), body, inline=body)
    disputed = _editorial_row(
        owner.id, blocked, str(uuid4()), body, inline=alternate if blocked_source == "hash" else None,
        provider="external-test" if blocked_source == "provider" else "native",
    )
    db.add_all([good, disputed])
    await db.flush()
    if blocked_source == "foreign_history":
        # The foreign bytes even match the claimed digest. Only ownership
        # makes this reference insufficient, so an unscoped lookup would leak.
        foreign = _editorial_row(other_owner.id, uuid4(), str(uuid4()), body, inline=body)
        foreign.metadata_ = {"html_text_version": 1}
        db.add(foreign)
        await db.flush()
        db.add(_retained_revision(foreign, 1, disputed.resource_id, body))
    if blocked_source == "divergent_history":
        db.add_all([_retained_revision(disputed, 1, disputed.resource_id, body),
                    _retained_revision(disputed, 2, disputed.resource_id, alternate)])
    await db.commit()
    initial = [(item.search_text, item.lock_version) for item in (good, disputed)]

    with pytest.raises(NativePostgresError, match=reason) as failure:
        await _run_native_projection()
    assert str(disputed.resource_id) not in str(failure.value)
    assert body not in str(failure.value) and alternate not in str(failure.value)
    for item, projection in zip((good, disputed), initial, strict=True):
        await db.refresh(item)
        assert (item.search_text, item.lock_version) == projection
        assert "html_text_version" not in item.metadata_

    # A legitimate owning row can provide the expected bytes and unblock the
    # same recomputation, without altering the historical records.
    disputed.memory_provider_code = "native"
    disputed.memory_content = body
    await db.commit()
    await _run_native_projection()
    for item in (good, disputed):
        await db.refresh(item)
        assert item.search_text == "Synthetic editorial source"
        assert item.metadata_["html_text_version"] == 1
