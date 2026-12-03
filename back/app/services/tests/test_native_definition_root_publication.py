"""A Service rename commits its scoped File Share/Memory publication atomically."""

from datetime import datetime, timezone
from hashlib import sha256
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.connection import Connection
from app.file_share import FileCatalogEntry, ResourceDescriptor, catalogue
from app.memory import MemoryItem
from app.memory.access import readable_item_clause
from app.memory.models import MemoryRevision
from app.services import ServiceModel
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.database.database import db_session_ctx
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
@pytest.mark.parametrize("configured", [False, True], ids=["historical-root", "file-share-binding"])
async def test_service_rename_republishes_only_its_live_roots_and_rolls_back(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch, configured: bool,
) -> None:
    from app.services.service import connection_schema_for_service
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "A synthetic catalogue root editor password 37"
    old_label, new_label = "Synthetic original root name", "Synthetic published root name"
    intentionally_unrelated = "Synthetic other Service label without publication"
    binding = {"service": "nextcloud", "base_url": "https://synthetic-share.example.test", "param_map": {}} if configured else None
    async with committed_database.begin() as writer:
        granted = (await writer.scalars(select(Privilege).where(Privilege.code == "SERVICE_EDIT"))).one()
        role = Role(code="synthetic-root-label-editor", privileges=[granted])
        account = User(email="synthetic-root-label-editor@example.com", is_active=True, language="fr",
                       hashed_password=encrypt_password(password))
        title = Title(label="Synthetic Service owner", gender="X")
        services = [ServiceModel(code=f"synthetic-editor-root-{kind}", label=old_label, file_share_config=binding,
                                 global_params={"services.fileindexing": {"value": "known_uris", "forced": True}} if configured else {},
                                 capabilities=["nextcloud.file_share"] if configured else [])
                    for kind in ("native", "oracle", "unrelated")]
        writer.add_all([role, account, title, *services])
        await writer.flush()
        built_in = (await writer.scalars(select(ServiceModel).where(ServiceModel.code == "file_sharing"))).one()
        native_id, oracle_id, unrelated_id, built_in_id, built_in_label = (
            services[0].id, services[1].id, services[2].id, built_in.id, built_in.label,
        )
        writer.add(Assignment(user_id=account.id, role_id=role.id, is_default=True))
        owner, peer = [Agent(user_id=account.id, title_id=title.id, code=f"synthetic-root-{kind}",
                             first_name="Synthetic", last_name=f"Root {kind}", agent_driver="internal")
                       for kind in ("owner", "peer")]
        writer.add_all([owner, peer])
        await writer.flush()
        owner_id, peer_id = owner.id, peer.id
        for service in services:
            service.connection_schema = connection_schema_for_service(service)
        connections = [Connection(agent_id=owner_id, service_id=service.id, active=True) for service in services]
        writer.add_all(connections)
        await writer.flush()
        roots: list[list[tuple[UUID, UUID, UUID]]] = []
        db_token = db_session_ctx.set(writer)
        try:
            for service, connection, size in zip(services, connections, (3, 3, 1), strict=True):
                uri = f"{service.code}://"
                stamp = (await writer.scalars(select(catalogue.binding_stamp()).select_from(Connection)
                    .join(ServiceModel, ServiceModel.id == Connection.service_id).where(Connection.id == connection.id))).one()
                ordered_ids = sorted(uuid4() for _ in range(size))
                current = []
                for index, entry_id in enumerate(ordered_ids):
                    now = datetime.now(timezone.utc)
                    descriptor = ResourceDescriptor(uri=uri, name="/", is_collection=True).model_dump(mode="json")
                    entry = FileCatalogEntry(id=entry_id, agent_id=owner_id, connection_id=connection.id, binding_stamp=stamp,
                                             runtime=("internal", "hermes", "claude")[index], uri=uri,
                                             uri_key=sha256(uri.encode()).hexdigest(), descriptor=descriptor,
                                             notes="Synthetic local note <retained>", enrichment_text="Synthetic stored description",
                                             operation_started_at=now, last_seen_at=now)
                    writer.add(entry)
                    await writer.flush()
                    await catalogue.project_entry(entry)
                    url = entry.memory_url
                    assert url is not None
                    current.append((entry.id, url.id, url.memory_node_id))
                    if index == 2:
                        curated = await writer.get(MemoryItem, url.memory_node_id)
                        assert curated is not None
                        curated.title = "Synthetic personal root title"
                        curated.metadata_ = {**curated.metadata_, "catalogue_manual_title": True, "catalogue_manual_content": True}
                roots.append(current)
        finally:
            db_session_ctx.reset(db_token)
        services[2].label = intentionally_unrelated  # A global sweep would change its stale root.

    async def snapshot(root: tuple[UUID, UUID, UUID]) -> tuple[object, ...]:
        entry_id, expected_url_id, item_id = root
        async with committed_database() as db:
            entry, node = await db.get(FileCatalogEntry, entry_id), await db.get(MemoryItem, item_id)
            assert entry is not None and node is not None
            assert entry.memory_url_id == expected_url_id and entry.memory_node_id == item_id
            assert node.owner_agent_id == owner_id and node.visibility == "private" and node.deletion_protected
            assert not node.read_only and node.managed_source_ref == str(entry_id)
            for agent_id, allowed in ((owner_id, item_id), (peer_id, None)):
                visible = await db.scalar(select(MemoryItem.id).where(MemoryItem.id == item_id, readable_item_clause(agent_id)))
                assert visible == allowed
            versions = tuple((revision.revision, revision.title, revision.content, revision.content_hash, revision.resource_id)
                             for revision in await db.scalars(select(MemoryRevision).where(MemoryRevision.item_id == item_id)
                                                               .order_by(MemoryRevision.revision)))
            return (node.title, node.revision, node.content, node.content_hash, node.resource_id, node.metadata_,
                    entry.notes, entry.enrichment_text, entry.binding_stamp, versions)

    async def service_label(service_id: int) -> str:
        async with committed_database() as db:
            return (await db.scalars(select(ServiceModel.label).where(ServiceModel.id == service_id))).one()

    native_roots, oracle_roots, unrelated_roots = roots
    before = [await snapshot(root) for root in native_roots]
    oracle_before = [await snapshot(root) for root in oracle_roots]
    unrelated_before = await snapshot(unrelated_roots[0])
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        signed = await native.post("/api/auth/login-json", json={"email": "synthetic-root-label-editor@example.com", "password": password})
        assert signed.status_code == 200, signed.text
        headers = {"Authorization": f"Bearer {signed.json()['access_token']}"}
        base = "/api/services"
        payload = {"label": new_label, **({"file_share_config": binding} if configured else {})}
        expected = await legacy.put(f"{base}/{oracle_id}", headers=headers, json=payload)
        assert expected.status_code == 200, expected.text
        result = await native.put(f"{base}/{native_id}", headers=headers, json=payload)
        assert result.status_code == 200, result.text
        assert await service_label(native_id) == await service_label(oracle_id) == new_label
        assert await snapshot(unrelated_roots[0]) == unrelated_before
        changed = [await snapshot(root) for root in native_roots]
        oracle = [await snapshot(root) for root in oracle_roots]
        for index in range(2):
            assert changed[index][:4] == oracle[index][:4]
            assert changed[index][0] == new_label and changed[index][1] == before[index][1] + 1
            assert changed[index][2:4] == before[index][2:4]
            assert changed[index][6:9] == before[index][6:9]
            assert changed[index][-1][:-1] == before[index][-1]
            assert oracle[index][-1][:-1] == oracle_before[index][-1]
        assert changed[2] == before[2] and oracle[2] == oracle_before[2]
        retry = await native.put(f"{base}/{native_id}", headers=headers, json=payload)
        assert retry.status_code == 200 and [await snapshot(root) for root in native_roots] == changed
        binding_change = await native.put(f"{base}/{native_id}", headers=headers, json={
            "label": "Synthetic incompatible binding rename",
            "connection_schema": {"params": {"new_parameter": {"type": "string"}}},
        })
        assert binding_change.status_code == 501 and await service_label(native_id) == new_label
        assert [await snapshot(root) for root in native_roots] == changed
        denied = await native.put(f"{base}/{built_in_id}", headers=headers, json={"label": "Forbidden system rename"})
        assert denied.status_code == 403 and await service_label(built_in_id) == built_in_label

        # A non-transactional sequence witnesses that the failure saw both the
        # renamed Service and the first already-published root in this same txn.
        first_node, failed_node = native_roots[0][2], native_roots[1][2]
        async with committed_database.begin() as writer:
            await writer.execute(text("CREATE SEQUENCE public.synthetic_service_root_revision_witness"))
            await writer.execute(text(f"""
                CREATE FUNCTION public.synthetic_fail_service_root_revision() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN
                    IF NEW.item_id = '{failed_node}'::uuid AND NEW.title = 'Synthetic rejected root name'
                    THEN
                        IF EXISTS(SELECT 1 FROM public.services WHERE id={native_id} AND label=NEW.title)
                           AND EXISTS(SELECT 1 FROM public.memory_items WHERE id='{first_node}'::uuid AND title=NEW.title)
                        THEN PERFORM nextval('public.synthetic_service_root_revision_witness'); END IF;
                        RAISE SQLSTATE 'P7099' USING MESSAGE = 'synthetic unrevealed root publication fault';
                    END IF;
                    RETURN NEW;
                END $$
            """))
            await writer.execute(text("""CREATE TRIGGER synthetic_service_root_revision_failure BEFORE INSERT ON public.memory_revisions
                FOR EACH ROW EXECUTE FUNCTION public.synthetic_fail_service_root_revision()"""))
        try:
            fault = await native.put(f"{base}/{native_id}", headers=headers, json={"label": "Synthetic rejected root name"})
            assert fault.status_code == 500 and "synthetic unrevealed" not in fault.text
            async with committed_database() as reader:
                assert await reader.scalar(text("SELECT is_called FROM public.synthetic_service_root_revision_witness"))
            assert await service_label(native_id) == new_label
            assert [await snapshot(root) for root in native_roots] == changed
            assert await snapshot(unrelated_roots[0]) == unrelated_before
        finally:
            async with committed_database.begin() as writer:
                await writer.execute(text("DROP TRIGGER synthetic_service_root_revision_failure ON public.memory_revisions"))
                await writer.execute(text("DROP FUNCTION public.synthetic_fail_service_root_revision()"))
                await writer.execute(text("DROP SEQUENCE public.synthetic_service_root_revision_witness"))
