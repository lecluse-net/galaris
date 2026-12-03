from __future__ import annotations

from hashlib import sha256
from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.agent.models import Agent, Title
from app.memory.dbadmin import register_dbadmin
from app.memory.models import MemoryItem, MemoryRevision
from app.task.models import Task, TaskStatus
from core.dbadmin import DbAdminActionStatus, DbAdminPhase, DbAdminRegistry, SchemaTransitionSet
from core.dbadmin.actions import run_actions, stage_actions
from core.user import UserModel


@pytest.mark.asyncio
async def test_legacy_revisions_keep_append_retry_semantics_after_reason_removal(
    dbadmin_db,
):
    db = dbadmin_db
    title = Title(label="Synthetic archive owner", gender="X")
    user = UserModel(email="synthetic-memory-upgrade@example.test", hashed_password="unused", is_active=True)
    db.add_all([title, user])
    await db.flush()
    owner = Agent(user_id=user.id, title_id=title.id, first_name="Synthetic",
                  last_name="Archive", code="synthetic-archive")
    db.add(owner)
    await db.flush()
    task = Task(label="Synthetic document update", status=TaskStatus.EXEC, agent_id=owner.id)
    db.add(task)
    await db.flush()
    document_id = uuid4()
    payload = "<p>Historical append.</p>"
    digest = sha256(payload.encode()).hexdigest()
    db.add(MemoryItem(id=document_id, owner_agent_id=owner.id, node_kind="memory",
        title="Synthetic historical source", provider_code="native", resource_id="", content=payload,
        content_hash=digest, content_type="text", media_type="text/html"))
    await db.flush()
    reasons = ("Document content appended", "Document passage edited", "")
    for index in range(2, 2 + len(reasons)):
        db.add(MemoryRevision(item_id=document_id, revision=index, task_id=task.id, provider_code="native",
            resource_id=str(uuid4()), content=payload, content_hash=digest, content_type="text",
            media_type="text/html", title="Synthetic historical source"))
    await db.commit()
    # Reconstitute the old representation only in the isolated PostgreSQL test DB.
    await db.execute(text("ALTER TABLE public.memory_revisions ADD COLUMN reason text NOT NULL DEFAULT ''"))
    for index, reason in enumerate(reasons, start=2):
        await db.execute(text(
            "UPDATE public.memory_revisions SET reason = :reason, document_append = false "
            "WHERE item_id = :item_id AND revision = :revision"
        ), {"reason": reason, "item_id": document_id, "revision": index})
    await db.commit()
    revisions = select(MemoryRevision.id, MemoryRevision.content_hash, MemoryRevision.resource_id).where(
        MemoryRevision.item_id == document_id).order_by(MemoryRevision.revision)
    before = list((await db.execute(revisions)).all())
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    delta = SchemaTransitionSet(removed_columns=frozenset({"memory_revisions.reason"}))
    phase = DbAdminPhase.AFTER_EXPAND
    key = "app.memory.document_append_marker"
    unrelated = SchemaTransitionSet(removed_columns=frozenset({"memory_candidates.reason"}))
    assert await run_actions(registry, phase, unrelated) == ((), ())
    await stage_actions(registry, delta)
    applied, issues = await run_actions(registry, phase, SchemaTransitionSet())
    assert not issues and [(result.key, result.status) for result in applied] == [(key, DbAdminActionStatus.APPLIED)]
    await db.execute(text("ALTER TABLE public.memory_revisions DROP COLUMN reason"))
    await db.commit()
    repeated, issues = await run_actions(registry, phase, delta)
    assert not issues and [(result.key, result.status) for result in repeated] == [(key, DbAdminActionStatus.ALREADY_SATISFIED)]
    assert list((await db.execute(revisions)).all()) == before
    markers = await db.scalars(select(MemoryRevision.document_append).where(
        MemoryRevision.item_id == document_id).order_by(MemoryRevision.revision))
    assert list(markers) == [True, False, False]
