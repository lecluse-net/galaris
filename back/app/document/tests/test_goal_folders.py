"""Goal tracking stays unclassified until each user explicitly files it.

These replace the retired automatic filing/rename/fan-out contracts. Ordinary
folder CRUD, ACL and concurrency remain covered by document tag/resource tests.
"""
from datetime import datetime, timezone
from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.agent import AgentManagementScope
from app.document import Document, DocumentAutomationJob, DocumentTag, DocumentTagAssignment
from app.document import document_tags
from app.document.library_queries import browse_document_library
from app.document.models import DocumentListPosition
from app.document.schemas import DocumentLibraryRequest, DocumentTagWrite
from app.goal import GoalCreate, GoalUpdate, goal_service
from app.goal.schemas import GoalAgentReferrerInput
from core.dbadmin import DbAdminActionStatus, DbAdminRegistry, DbAdminVerdict, orchestrator
from core.user import UserModel


async def create_goal(db, agents):
    user = UserModel(email=f"filing-{uuid4()}@example.test", hashed_password="unused", is_active=True)
    db.add(user)
    await db.flush()
    agents[0].user_id = user.id
    await db.commit()
    goal = await goal_service.create(GoalCreate(
        title="Synthetic objective", description="<p>Objective</p>", agent_id=agents[0].id,
        referrer=GoalAgentReferrerInput(type="AGENT", agent_id=agents[1].id), active=False,
    ))
    return goal, user


@pytest.mark.asyncio
async def test_tracking_is_in_unclassified_list_and_never_in_tree_by_default(db, agents, memory_storage):
    goal, user = await create_goal(db, agents)
    tracking = await db.get(Document, goal.tracking_document_id)
    assert "document_path" not in tracking.metadata_
    assert await db.scalar(select(DocumentTag.id).where(DocumentTag.user_id == user.id)) is None
    assert await db.scalar(select(DocumentTagAssignment.id).where(DocumentTagAssignment.document_id == tracking.id)) is None
    assert await db.scalar(select(DocumentListPosition.id).where(
        DocumentListPosition.document_id == tracking.id, DocumentListPosition.at_root.is_(True))) is None
    for classification, expected in (("unclassified", {tracking.id}), ("root", set()), ("classified", set())):
        page = await browse_document_library(DocumentLibraryRequest(classification=classification),
            managed_agent_ids={agents[0].id}, user_id=user.id)
        assert {entry.item.id for entry in page.entries} == expected
    assert await db.scalar(select(DocumentAutomationJob.id).where(DocumentAutomationJob.kind == "goal_folder_reconcile")) is None


@pytest.mark.asyncio
async def test_manual_classification_survives_goal_renaming_and_reconciliation(db, agents, memory_storage):
    goal, user = await create_goal(db, agents)
    folder = await document_tags.write_tag(user.id, DocumentTagWrite(name="My projects"))
    scope = AgentManagementScope(user.id, frozenset({agents[0].id}))
    await document_tags.move_document(scope, goal.tracking_document_id, folder.id)
    updated = await goal_service.update(goal.id, GoalUpdate(expected_revision=goal.revision, title="Renamed objective"))
    assert await db.scalar(select(DocumentTagAssignment.tag_id).where(
        DocumentTagAssignment.document_id == goal.tracking_document_id)) == folder.id
    assert (await db.get(DocumentTag, folder.id)).name == "My projects"
    assert updated.tracking_document_id == goal.tracking_document_id
    await document_tags.write_tag(user.id, DocumentTagWrite(name="Personal name"), folder.id)
    assert (await db.get(DocumentTag, folder.id)).name == "Personal name"
    await document_tags.move_document(scope, goal.tracking_document_id, None)
    assert await db.scalar(select(DocumentTagAssignment.id).where(
        DocumentTagAssignment.document_id == goal.tracking_document_id)) is None
    assert await db.scalar(select(DocumentListPosition.id).where(
        DocumentListPosition.document_id == goal.tracking_document_id,
        DocumentListPosition.at_root.is_(True))) is None


@pytest.mark.asyncio
async def test_native_filing_retirement_converges_without_touching_personal_classification(committed_database, monkeypatch):
    registry = DbAdminRegistry()
    registry.register_native_actions("app.document.goal_filing")
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _: None)
    async with committed_database.begin() as db:
        await db.execute(text("ALTER TABLE public.document_tags ADD COLUMN goal_id uuid"))
        owner = UserModel(email="legacy-filing@example.test", hashed_password="unused", is_active=True)
        db.add(owner)
        await db.flush()
        folder = DocumentTag(name="Personal folder", user_id=owner.id)
        tracking = Document(title="Synthetic tracking", owner_user_id=owner.id, provider_code="native",
                            resource_id=str(uuid4()), content="<p>Synthetic</p>", content_hash="0" * 64,
                            metadata_={"goal_document_kind": "tracking", "document_path": "obsolete", "kept": True})
        ordinary = Document(title="Synthetic ordinary", owner_user_id=owner.id, provider_code="native",
                            resource_id=str(uuid4()), content="<p>Synthetic</p>", content_hash="0" * 64,
                            metadata_={"document_path": "still usable"})
        retired = DocumentAutomationJob(kind="goal_folder_reconcile", idempotency_key="synthetic-filing",
                                        status="running", locked_at=datetime.now(timezone.utc), last_error="synthetic failure")
        other = DocumentAutomationJob(kind="goal_folder_reconcile", idempotency_key="synthetic-filing-history",
                                      status="error", last_error="retained history")
        db.add_all([folder, tracking, ordinary, retired, other])
        await db.flush()
        db.add(DocumentTagAssignment(tag_id=folder.id, document_id=tracking.id))
        ids = folder.id, tracking.id, ordinary.id, retired.id, other.id

    installed = await orchestrator.synchronize_database(target_registry=registry)
    assert installed.verdict is DbAdminVerdict.CONVERGED, installed.issues
    assert [(item.key, item.status) for item in installed.action_results] == [
        ("app.document.retire_goal_filing", DbAdminActionStatus.APPLIED),
    ]
    replayed = await orchestrator.synchronize_database(target_registry=registry)
    assert replayed.verdict is DbAdminVerdict.CONVERGED and not replayed.action_results
    folder_id, tracking_id, ordinary_id, retired_id, other_id = ids
    async with committed_database() as db:
        assert (await db.get(Document, tracking_id)).metadata_ == {"goal_document_kind": "tracking", "kept": True}
        assert (await db.get(Document, ordinary_id)).metadata_ == {"document_path": "still usable"}
        assert await db.scalar(select(DocumentTagAssignment.tag_id).where(
            DocumentTagAssignment.document_id == tracking_id,
        )) == folder_id
        retired = await db.get(DocumentAutomationJob, retired_id)
        assert (retired.status, retired.locked_at, retired.last_error) == ("success", None, None)
        assert (await db.get(DocumentAutomationJob, other_id)).last_error == "retained history"


@pytest.mark.asyncio
async def test_old_filing_jobs_drain_without_recreating_folders(db, agents, memory_storage, monkeypatch):
    from contextlib import asynccontextmanager
    from app.document import automation
    goal, user = await create_goal(db, agents)
    job = DocumentAutomationJob(kind="goal_folder_reconcile", idempotency_key=uuid4().hex,
        payload={"user_id": user.id, "goal_id": str(goal.id)})
    db.add(job)
    await db.commit()

    @asynccontextmanager
    async def session():
        yield db
        await db.commit()

    monkeypatch.setattr(automation, "get_db_session", session)
    assert await automation.process_next()
    await db.refresh(job)
    assert job.status == "success"
    assert await db.scalar(select(DocumentTag.id).where(DocumentTag.user_id == user.id)) is None
