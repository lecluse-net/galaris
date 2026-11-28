from __future__ import annotations

import json
from datetime import datetime, timedelta, timezone
from pathlib import Path
from uuid import UUID, uuid4

import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent.models import Agent
from app.llm import LlmProfile
from app.file_share.resource_contracts import ResourceContext
from app.file_share import resource_service, mcp as file_mcp
from app.memory import MessengerContactObservation, mcp, observe_messenger_contact, service
from app.memory.models import (
    MemoryContactItem,
    MemoryItem,
    MemoryRevision,
    MemorySource,
)
from app.memory.schemas import MemoryItemUpdate, MemoryPayload
from app.document import mcp as document_mcp, DocumentRevision, resource_service as documents
from app.document.tests.revision_helpers import revision_clock as revision_clock
from app.memory.tests.document_fixtures import project_document, edit_document_summary
from app.memory.tests.fact_fixtures import remember_fact
from app.messenger.models import Message, Room, MessengerUser
from app.task.models import Task, TaskStatus
from app.services.mcp_loader import (
    McpToolContext,
    load_mcp_tools,
    mcp_tool_names_by_service_code,
)


async def share_document(ctx, *, document_id, **kwargs):
    from app.connection.facade import get_or_create_connection
    from app.services import ServiceModel
    from core.database import get_db

    service_id = await get_db().scalar(select(ServiceModel.id).where(ServiceModel.code == "document"))
    await get_or_create_connection(service_id, ctx.agent_id, active=True, commit=False)
    state = json.loads(await document_mcp.document_sharing(ctx, document_id))
    return await document_mcp.document_share(ctx, document_id,
        expected_lock_version=state["lock_version"], **kwargs)


def test_memory_mcp_family_is_discovered_once() -> None:
    names = mcp_tool_names_by_service_code()
    expected = {
        "memory_remember",
        "memory_upcoming",
        "memory_forget",
        "memory_summarize",
    }
    assert set(names["memory"]) == expected
    assert {"document_share", "document_sharing"} <= set(names["document"])
    assert "document_show" in names["document"]
    assert {
        "memory_search",
        "memory_get",
        "memory_index",
        "document_read",
        "document_append",
    }.isdisjoint(names["memory"])
    all_names = [definition.name for definition in load_mcp_tools()]
    assert all(all_names.count(name) == 1 for name in expected)


def test_memory_remember_description_preserves_storage_contract() -> None:
    definition = next(
        item for item in load_mcp_tools() if item.name == "memory_remember"
    )

    assert "Store one durable governed memory" in definition.description
    assert "do not wait for an explicit request" not in definition.description


@pytest.mark.asyncio
async def test_memory_remember_requires_structured_facts_and_preserves_typed_values_and_contact_links(db, agents, memory_storage):
    from app.memory.models import MemoryLink
    owner, _ = agents
    contact = await observe_messenger_contact(MessengerContactObservation(owner_agent_id=owner.id,
        messaging_id="matrix", user_id="@synthetic-fact:example.org", display_name="Nina Fiction"))
    ctx = McpToolContext(agent_id=owner.id, runtime="internal")
    for content in (
        "<p>Nina Fiction told me yesterday that she wants weekly reports.</p>",
        json.dumps({"predicate": "report_schedule", "value": {"day": "friday", "format": "pdf"}}),
    ):
        rejected = json.loads(await mcp.memory_remember(ctx, content=content))
        assert rejected["status"] == "rejected" and rejected["rejection_reason"] == "atomic_fact_required"
        assert rejected["memory_id"] is None
    memory_ids = set()
    for predicate, value in [("report_frequency", "weekly"), ("wants_email_reports", True), ("report_limit", 3)]:
        stored = json.loads(await mcp.memory_remember(ctx, expected_revision=1, fact={"subject_ref": f"memory://{contact}",
            "predicate": predicate, "value": value}))
        assert stored["status"] == "stored"
        memory_ids.add(stored["memory_id"])
        item = await db.get(MemoryItem, UUID(stored["memory_id"]))
        fact = item.metadata_["atomic_fact"]
        assert fact["subject_ref"] == f"memory://{contact}"
        assert fact["predicate"] == predicate and fact["value"] == value
        assert type(fact["value"]) is type(value)
        assert "yesterday" not in item.content and "told me" not in item.content
        assert await db.scalar(select(MemoryLink.id).where(MemoryLink.source_item_id == item.id,
            MemoryLink.target_item_id == contact, MemoryLink.relation_type == "fact_subject")) is not None
    assert len(memory_ids) == 3
    rejected = json.loads(await mcp.memory_remember(ctx, fact={"subject_ref": f"memory://{contact}",
        "predicate": "email", "value": "nina@example.org"}))
    assert rejected["rejection_reason"] == "contact_coordinates"
    forgotten = json.loads(await mcp.memory_forget(ctx, memory_id=stored["memory_id"]))
    assert forgotten["memory_id"] == stored["memory_id"]
    assert await service.item_record(contact) is not None
    protected = json.loads(await mcp.memory_forget(ctx, memory_id=str(contact)))
    assert "error" in protected


@pytest.mark.asyncio
@pytest.mark.parametrize("already_in_contacts", [False, True])
async def test_memory_remember_does_not_duplicate_a_phone_in_generic_memory(
    db, agents, memory_storage, monkeypatch, already_in_contacts,
):
    from app.memory import ContactCoordinates, ContactPhoneNumber, create_address_book_contact, get_messenger_contact
    from core.params import runtime_settings

    monkeypatch.setattr(runtime_settings, "LOCALIZATION", "France")
    owner, _ = agents
    contact = None
    if already_in_contacts:
        contact = await create_address_book_contact(owner_agent_id=owner.id, display_name="Nina Fiction",
            coordinates=ContactCoordinates(phone_numbers=[ContactPhoneNumber(number="+33 7 06 05 04 03", country="FR")]))
    ctx = McpToolContext(agent_id=owner.id, runtime="internal")
    arguments = dict(content="<p>Le numéro de téléphone de Nina Fiction est le 07 06 05 04 03.</p>",
                     title="Téléphone de Nina Fiction")
    result = json.loads(await remember_fact(ctx, **arguments))
    assert result["status"] == "rejected"
    assert result["memory_id"] is None
    assert result["rejection_reason"] == "contact_coordinates"
    assert (await db.scalars(select(MemoryItem).where(MemoryItem.owner_agent_id == owner.id,
        MemoryItem.source_managed.is_(False), MemoryItem.node_kind == "memory"))).all() == []
    replay = json.loads(await remember_fact(ctx, **arguments))
    assert replay["acquisition_id"] == result["acquisition_id"]
    assert replay["status"] == "rejected"
    if contact is not None:
        assert (await get_messenger_contact(contact.memory_item_id)).coordinates == contact.coordinates
    preference = json.loads(await remember_fact(ctx,
        content="<p>Nina Fiction préfère être appelée le matin.</p>"))
    assert preference["status"] == "stored"
    assert preference["memory_id"] is not None


@pytest.mark.asyncio
async def test_explicit_contradiction_preserves_both_claims_and_rejects_stale_or_foreign_targets(agents, memory_storage):
    from app.memory.schemas import MemoryItemCreate
    from app.memory.models import MemoryLink
    from core.database import get_db
    owner, peer = agents
    old, _ = await service.create_item(MemoryItemCreate(owner_agent_id=owner.id,
        title='Synthetic report format', payload=MemoryPayload(text='<p>The report uses XML.</p>')))
    foreign, _ = await service.create_item(MemoryItemCreate(owner_agent_id=peer.id,
        title='Other private format', payload=MemoryPayload(text='<p>Another agent uses JSON.</p>')))
    ctx = McpToolContext(agent_id=owner.id, runtime='internal')
    content = '<p>Explicit correction: the report uses CSV, not XML.</p>'
    stale = json.loads(await remember_fact(ctx, content=content,
        contradicts_memory_id=str(old.id), expected_revision=old.revision + 1))
    assert 'error' in stale
    denied = json.loads(await remember_fact(ctx, content=content,
        contradicts_memory_id=str(foreign.id), expected_revision=foreign.revision))
    assert 'error' in denied
    result = json.loads(await remember_fact(ctx, content=content,
        contradicts_memory_id=str(old.id), expected_revision=old.revision))
    assert result['status'] == 'stored'
    corrected = UUID(result['memory_id'])
    assert corrected != old.id
    assert (await service.item_record(old.id)).deleted_at is None
    link = await get_db().scalar(select(MemoryLink).where(MemoryLink.source_item_id == old.id,
        MemoryLink.target_item_id == corrected, MemoryLink.relation_type == 'contradicts'))
    assert link is not None
    repeated = json.loads(await remember_fact(ctx, content=content,
        contradicts_memory_id=str(old.id), expected_revision=old.revision))
    assert repeated['memory_id'] == result['memory_id']
    from app.memory.schemas import MemoryTemporalAnchor
    anchor = MemoryTemporalAnchor(month=9, day=27)
    anchored = json.loads(await remember_fact(ctx, content=content, temporal=anchor,
        contradicts_memory_id=str(old.id), expected_revision=old.revision))
    assert anchored['memory_id'] != result['memory_id']
    assert (await service.item_record(UUID(anchored['memory_id']))).temporal == anchor.model_dump(mode='json')


@pytest.mark.asyncio
async def test_contradiction_rechecks_revision_after_admission_and_can_retry_after_rereading(agents, memory_storage, monkeypatch):
    from app.memory import acquisition_service
    from app.memory.schemas import MemoryItemCreate
    owner, _ = agents
    old, _ = await service.create_item(MemoryItemCreate(owner_agent_id=owner.id,
        title='Synthetic correction race', payload=MemoryPayload(text='<p>Report format is XML.</p>')))
    target_id, first_revision = old.id, old.revision
    original = acquisition_service.acquire_memory
    async def interleaved(data, **kwargs):
        if data.action == 'contradict':
            await service.update_item(target_id, MemoryItemUpdate(
                payload=MemoryPayload(text='<p>Archive report format is XML.</p>'), expected_revision=first_revision),
                actor_agent_id=owner.id)
        return await original(data, **kwargs)
    monkeypatch.setattr(acquisition_service, 'acquire_memory', interleaved)
    ctx = McpToolContext(agent_id=owner.id, runtime='internal')
    content = '<p>Confirmed correction: archive report format is CSV.</p>'
    failed = json.loads(await remember_fact(ctx, content=content,
        contradicts_memory_id=str(target_id), expected_revision=first_revision))
    assert 'error' in failed and 'changed' in failed['error']
    assert failed['memory_preserved'] and not failed['contradiction_linked']
    monkeypatch.setattr(acquisition_service, 'acquire_memory', original)
    current = await service.item_record(target_id)
    retried = json.loads(await remember_fact(ctx, content=content,
        contradicts_memory_id=str(target_id), expected_revision=current.revision))
    assert retried['status'] == 'stored' and UUID(retried['memory_id']) != target_id
    assert retried['memory_id'] == failed['memory_id'] and retried['contradiction_linked']


@pytest.mark.asyncio
@pytest.mark.parametrize("runtime", ["internal", "hermes"])
async def test_sharing_tools_expose_team_and_human_targets_without_breaking_agent_calls(runtime):
    from app.services.mcp_loader import build_galaris_fastmcp

    server = build_galaris_fastmcp(1, runtime=runtime, enabled_service_codes={"document"})
    tools = {tool.name: tool for tool in await server.list_tools()}
    for name in ("document_share",):
        parameters = tools[name].parameters
        assert {"agent_id", "team_id", "user_id", "access", "expected_lock_version"} <= parameters["properties"].keys()
        assert "agent_id" not in parameters.get("required", [])
    assert {"document_id", "kind", "search", "offset", "limit"} <= tools["document_sharing"].parameters["properties"].keys()


@pytest.mark.asyncio
async def test_memory_remember_schema_accepts_json_encoded_keywords() -> None:
    from app.services.mcp_loader import build_galaris_fastmcp

    server = build_galaris_fastmcp(
        1,
        runtime="internal",
        enabled_service_codes={"memory"},
    )
    tools = {tool.name: tool for tool in await server.list_tools()}

    keyword_schema = tools["memory_remember"].parameters["properties"]["keywords"]
    assert "reason" not in tools["memory_remember"].parameters["properties"]
    accepted_types = {
        variant.get("type") for variant in keyword_schema["anyOf"]
    }
    assert {"array", "string", "null"} <= accepted_types


@pytest.mark.asyncio
async def test_memory_remember_normalizes_json_encoded_keywords(
    db: AsyncSession,
    agents: tuple[Agent, Agent],
    memory_storage: Path,
) -> None:
    del memory_storage
    owner, _peer = agents

    result = json.loads(
        await remember_fact(
            McpToolContext(agent_id=owner.id, runtime="internal"),
            content="Deux capteurs équipent le robot Lyra : température et pression.",
            title="Capteurs du robot Lyra",
            keywords='["Lyra", "température", "pression"]',
        )
    )

    memory = await db.get(MemoryItem, UUID(str(result["memory_id"])))
    assert memory is not None
    assert memory.keywords == ["Lyra", "température", "pression"]


@pytest.mark.asyncio
@pytest.mark.parametrize("scope_source", ["task", "text", "voice"])
async def test_memory_remember_seals_identical_facts_to_the_exact_contact(
    db: AsyncSession,
    agents: tuple[Agent, Agent],
    memory_storage: Path,
    scope_source: str,
) -> None:
    del memory_storage
    owner, _peer = agents
    alice_contact = await observe_messenger_contact(
        MessengerContactObservation(
            owner_agent_id=owner.id,
            messaging_id="matrix",
            user_id="@alice-mcp:example.test",
            display_name="Alice",
        )
    )
    bob_contact = await observe_messenger_contact(
        MessengerContactObservation(
            owner_agent_id=owner.id,
            messaging_id="matrix",
            user_id="@bob-mcp:example.test",
            display_name="Bob",
        )
    )
    alice_task = Task(
        label="Conversation with Alice",
        status=TaskStatus.EXEC,
        agent_id=owner.id,
        contact_memory_item_id=alice_contact,
    )
    bob_task = Task(
        label="Conversation with Bob",
        status=TaskStatus.EXEC,
        agent_id=owner.id,
        contact_memory_item_id=bob_contact,
    )
    db.add_all([alice_task, bob_task])
    await db.flush()

    async def remember(task: Task) -> dict[str, object]:
        return json.loads(
            await remember_fact(
                McpToolContext(
                    agent_id=owner.id,
                    runtime="internal",
                    task_id=task.id,
                ),
                content="La personne est à la plage.",
                title="Localisation déclarée",
            )
        )

    alice_memory = await remember(alice_task)
    bob_memory = await remember(bob_task)

    assert alice_memory["memory_id"] != bob_memory["memory_id"]
    memberships = list((await db.scalars(select(MemoryContactItem))).all())
    assert {
        (membership.item_id, membership.contact_item_id)
        for membership in memberships
    } >= {
        (UUID(str(alice_memory["memory_id"])), alice_contact),
        (UUID(str(bob_memory["memory_id"])), bob_contact),
    }

    from app.conversation.contracts import ConversationTurn
    search_ctx = McpToolContext(agent_id=owner.id, runtime="internal", task_id=alice_task.id)
    if scope_source != "task":
        search_ctx = McpToolContext(agent_id=owner.id, runtime="internal", resources={
            "conversation_turn": ConversationTurn(
                room_id=uuid4(), round_id=uuid4(), agent_id=owner.id, language="fr",
                objective="Find the current contact's location", messages=(),
                origin=scope_source, contact_memory_item_id=alice_contact,
            ),
        })
    alice_search = json.loads(
        await file_mcp.search_files(
            search_ctx,
            "memory://", "plage", mode="semantic",
        )
    )
    assert [hit["resource"]["uri"] for hit in alice_search["hits"]] == [
        f"memory://{alice_memory['memory_id']}"
    ]


@pytest.mark.asyncio
@pytest.mark.parametrize("embedding_configured", [False, True])
async def test_memory_mcp_remember_search_read_and_summarize(
    db: AsyncSession,
    agents: tuple[Agent, Agent],
    memory_storage: Path,
    monkeypatch: pytest.MonkeyPatch,
    embedding_configured: bool,
) -> None:
    del memory_storage
    if not embedding_configured:
        profile = (await db.scalars(select(LlmProfile))).one()
        profile.vector_llm_id = None
        await db.flush()
    owner, _peer = agents
    start = datetime(2026, 7, 30, 9, 0, tzinfo=timezone.utc)
    previous_task = Task(
        label="Previous conversation subject",
        status=TaskStatus.SUCCESS,
        agent_id=owner.id,
        created_at=start,
        message_platform="nextcloud_talk",
        message_group_id="room-1",
        data={"message_id": "message-previous"},
    )
    task = Task(
        label="Current conversation subject",
        status=TaskStatus.EXEC,
        agent_id=owner.id,
        created_at=start + timedelta(minutes=1),
        message_platform="nextcloud_talk",
        message_group_id="room-1",
        data={"message_id": "message-current"},
    )
    db.add_all([previous_task, task])
    await db.flush()
    previous_ctx = McpToolContext(
        agent_id=owner.id,
        runtime="internal",
        task_id=previous_task.id,
    )
    previous_memory = json.loads(
        await remember_fact(
            previous_ctx,
            content="The previous turn established the deployment baseline.",
            title="Previous deployment baseline",
        )
    )
    assert previous_memory["task_associated"] is True
    assert previous_memory["links_created"] == 0
    assert previous_memory["topic_projection_pending"] is True
    ctx = McpToolContext(
        agent_id=owner.id,
        runtime="internal",
        task_id=task.id,
    )

    indexed = json.loads(
        await remember_fact(
            ctx,
            content="Use Atlas for every declarative database schema change.",
            title="Database schema convention",
            keywords=["atlas", "database"],
        )
    )
    memory_id = str(indexed["memory_id"])
    assert indexed["created"] is True
    assert indexed["task_associated"] is True
    assert indexed["links_created"] == 0
    assert indexed["topic_projection_pending"] is True

    searched = json.loads(await file_mcp.search_files(ctx, "memory://", "Atlas database", mode="semantic"))
    assert searched["hits"][0]["resource"]["uri"] == f"memory://{memory_id}"
    assert searched["hits"][0]["source_refs"] == [f"task:{task.id}"]
    assert searched["retrieval_mode"] == "lexical"
    assert searched["degraded"] is True
    assert searched["degradation_reason"] == (
        "embedding_index_empty" if embedding_configured else "embedding_not_configured"
    )

    loaded = json.loads(await file_mcp.read_file(ctx, f"memory://{memory_id}"))
    # The editor view is generated from raw fields; retain the fact, not a
    # historical paragraph wrapper.
    assert "Use Atlas for every declarative database schema change." in loaded["content"]
    memory = await db.get(MemoryItem, UUID(memory_id))
    assert memory is not None
    assert memory.access_count == 2
    assert memory.last_accessed_at is not None
    assert memory.updated_at is None

    remembered = json.loads(
        await remember_fact(
            ctx,
            content="The user prefers French answers.",
            title="Language preference",
        )
    )
    assert remembered["created"] is True
    assert remembered["status"] == "stored"
    assert remembered["memory_id"]
    assert remembered["task_associated"] is True
    assert remembered["links_created"] == 0
    assert remembered["topic_projection_pending"] is True

    class MessengerWithHistory:
        async def history(
            self, room_id: str, limit: int = 20
        ) -> list[Message]:
            assert room_id == "room-1"
            assert limit == 20
            message = Message(
                id=uuid4(),
                connection_id=1,
                service_id=1,
                platform="test",
                remote_message_id="message-1",
                direction="inbound",
                text="La procédure Atlas a été confirmée.",
            )
            message.sender = MessengerUser(
                id=uuid4(),
                service_id=1,
                external_id="nicolas",
                display_name="Nicolas",
            )
            message.room = Room(
                id=uuid4(),
                connection_id=1,
                external_id=room_id,
                label=room_id,
                kind="group",
                conversation_type="text",
            )
            return [message]

    async def fake_messenger_for_agent(agent_id: int) -> MessengerWithHistory:
        assert agent_id == owner.id
        return MessengerWithHistory()

    monkeypatch.setattr(
        "app.messenger.messenger_for_agent", fake_messenger_for_agent
    )
    from unittest.mock import AsyncMock
    from app.memory import conversation_summary
    monkeypatch.setattr(conversation_summary, "summarize_transcript", AsyncMock(
        return_value=[{"predicate": "decision_confirmed", "value": True}]
    ))
    summarized = json.loads(
        await mcp.memory_summarize(ctx, room_id="room-1", limit=20)
    )
    assert summarized["created"] is True
    assert summarized["status"] == "stored"
    assert summarized["memory_id"]
    assert summarized["task_associated"] is True
    assert summarized["links_created"] == 0
    assert summarized["topic_projection_pending"] is True

    task_sources = list(
        (
            await db.scalars(
                select(MemorySource).where(
                    MemorySource.source_kind == "task",
                    MemorySource.source_ref == f"task:{task.id}",
                )
            )
        ).all()
    )
    assert {str(source.item_id) for source in task_sources} == {
        memory_id,
        str(remembered["memory_id"]),
        str(summarized["memory_id"]),
    }
@pytest.mark.asyncio
async def test_working_documents_are_bounded_mutable_and_shared_between_agents(
    db: AsyncSession,
    agents: tuple[Agent, Agent],
    memory_storage: Path,
    revision_clock,
) -> None:
    del memory_storage
    owner, peer = agents
    owner_task = Task(
        label="Collaborative research",
        status=TaskStatus.EXEC,
        agent_id=owner.id,
    )
    peer_task = Task(
        label="Collaborative review",
        status=TaskStatus.EXEC,
        agent_id=peer.id,
    )
    db.add_all([owner_task, peer_task])
    await db.flush()
    owner_ctx = McpToolContext(
        agent_id=owner.id,
        runtime="internal",
        task_id=owner_task.id,
    )
    peer_ctx = McpToolContext(
        agent_id=peer.id,
        runtime="internal",
        task_id=peer_task.id,
    )

    created = await resource_service.resource_create(
        ResourceContext(
            agent_id=owner.id,
            runtime="internal",
            task_id=owner_task.id,
        ),
        "document://",
        b"<h1>Findings</h1><p>The draft uses option A.</p><h2>Evidence</h2><p>Initial.</p>",
        name="Release investigation",
    )
    document_id = created.uri.removeprefix("document://")
    await project_document(UUID(document_id))
    assert created.state == "created"

    owner_search = json.loads(
        await file_mcp.search_files(owner_ctx, "document://", "release investigation", mode="semantic")
    )
    assert owner_search["hits"][0]["resource"]["uri"] == f"document://{document_id}"
    with pytest.raises(service.MemoryConflictError, match="Use document://"):
        await file_mcp.read_file(owner_ctx, f"memory://{document_id}")
    await edit_document_summary(
        UUID(document_id), MemoryItemUpdate(expected_revision=1,
            payload=MemoryPayload(text="<p>Independent findings synthesis.</p>")),
        actor_agent_id=owner.id,
    )
    item, content, *_ = await service.get_item(UUID(document_id), agent_id=owner.id, memory_content=True)
    assert content.decode() == "<p>Independent findings synthesis.</p>"
    assert item.document.revision == 1

    repeated_suffix = await resource_service.resource_append(
        ResourceContext(
            agent_id=owner.id,
            runtime="internal",
            task_id=owner_task.id,
        ),
        f"document://{document_id}",
        "<p>Initial.</p>",
        expected_revision=created.revision,
    )
    assert repeated_suffix.state == "appended"

    invisible = json.loads(
        await file_mcp.search_files(peer_ctx, "document://", "release investigation", mode="semantic")
    )
    assert invisible["hits"] == []

    shared_read = json.loads(
        await share_document(
            owner_ctx,
            document_id=document_id,
            agent_id=peer.id,
            access="read",
        )
    )
    assert [(grant["kind"], grant["id"], grant["can_write"]) for grant in shared_read["grants"]] == [("agent", peer.id, False)]
    peer_passage = json.loads(
        await file_mcp.read_file(peer_ctx, f"document://{document_id}", offset=2, max_chars=30)
    )
    assert peer_passage["content"].startswith("<h2>Evidence</h2>")
    peer_info = json.loads(await file_mcp.file_info(peer_ctx, f"document://{document_id}"))
    assert "write" not in peer_info["capabilities"]
    with pytest.raises(documents.DocumentPermissionError, match="access denied"):
        await resource_service.resource_edit(
            ResourceContext(
                agent_id=peer.id,
                runtime="internal",
                task_id=peer_task.id,
            ),
            f"document://{document_id}",
            start_line=2,
            end_line=2,
            content="<p>Reviewed.</p>",
            expected_revision=repeated_suffix.revision,
        )

    shared_edit = json.loads(
        await share_document(
            owner_ctx,
            document_id=document_id,
            agent_id=peer.id,
            access="edit",
        )
    )
    assert [(grant["kind"], grant["id"], grant["can_write"]) for grant in shared_edit["grants"]] == [("agent", peer.id, True)]
    edited = await resource_service.resource_edit(
        ResourceContext(
            agent_id=peer.id,
            runtime="internal",
            task_id=peer_task.id,
        ),
        f"document://{document_id}",
        start_line=2,
        end_line=2,
        content="<p>The reviewed draft uses option B.</p>",
        expected_revision=repeated_suffix.revision,
    )
    assert edited.state == "edited"
    appended = await resource_service.resource_append(
        ResourceContext(
            agent_id=peer.id,
            runtime="internal",
            task_id=peer_task.id,
        ),
        f"document://{document_id}",
        "<h2>Review</h2><p>Validated by the peer.</p>",
        expected_revision=edited.revision,
    )
    assert appended.state == "appended"
    duplicate_retry = await resource_service.resource_append(
        ResourceContext(
            agent_id=peer.id,
            runtime="internal",
            task_id=peer_task.id,
        ),
        f"document://{document_id}",
        "<h2>Review</h2><p>Validated by the peer.</p>",
        expected_revision=edited.revision,
    )
    assert duplicate_retry.state == "unchanged"
    assert duplicate_retry.revision == appended.revision

    current = await resource_service.resource_read(
        ResourceContext(
            agent_id=owner.id,
            runtime="internal",
            task_id=owner_task.id,
        ),
        f"document://{document_id}",
    )
    assert "option B" in current.content
    assert "Validated by the peer" in current.content
    peer_forget = json.loads(await mcp.memory_forget(peer_ctx, document_id))
    assert "cannot be forgotten" in peer_forget["error"]

    await revision_clock.settle()
    revisions = list(
        (
            await db.scalars(
                select(DocumentRevision)
                .where(DocumentRevision.document_id == UUID(document_id))
                .order_by(DocumentRevision.revision)
            )
        ).all()
    )
    assert revisions[0].task_id == owner_task.id
    assert peer_task.id in {revision.task_id for revision in revisions}
    assert peer.id in {
        revision.author_agent_id
        for revision in revisions
        if revision.author_agent_id is not None
    }

    removed = json.loads(
        await share_document(
            owner_ctx,
            document_id=document_id,
            agent_id=peer.id,
            access="none",
        )
    )
    assert removed["grants"] == []
    with pytest.raises(documents.DocumentPermissionError, match="access denied"):
        await file_mcp.read_file(peer_ctx, f"document://{document_id}")
