from __future__ import annotations
from app.document import resource_service as documents

from pathlib import Path
from datetime import datetime, timezone
from hashlib import sha256
from collections.abc import Iterator

import pytest
from loguru import logger
from sqlalchemy import func, select, text, update
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent.models import Agent, AgentTeam
from app.goal import goal_service
from app.goal.schemas import GoalUpdate
from app.goal.models import (
    Goal,
    GoalCycle,
    GoalCycleStatus,
    GoalReferrerType,
    GoalStatus,
    GoalVerdict,
)
from app.goal.tests.factories import make_goal
from app.document.document_service import create_document
from app.document.models import Document, DocumentRevision
from app.memory import service, source_projection
from app.memory.dbadmin import _reconcile_source_projections
from app.memory.models import MemoryAutomationJob, MemoryItem, MemoryLink, MemoryRevision, MemorySource
from app.memory.schemas import MemoryItemCreate, MemoryItemUpdate, MemoryPayload, MemorySearchRequest
from app.document.schemas import DocumentGrantUpdate
from app.memory.source_projection import (
    agent_projection,
    agent_to_markdown,
    rebuild_source_memories,
    sync_agent_source,
    sync_goal_source,
)
from app.task.models import Task, TaskStatus
from app.agent.contracts import ExecutionResult
from app.share import ShareEffectiveAccess, ShareGrant
from core import settings
from core.dbadmin import DbAdminFatalError, DbAdminRegistry
from core.dbadmin._internal.dataset_merge import run_native_reconciler
from core.dbadmin.datasource import DbAdminNativeReconciler
from core.team import TeamModel
from core.util import convert_to_html, normalize_html, visible_text
from modules import load_dbadmin_contributions


async def _goal_with_cycle(
    db: AsyncSession, owner: Agent, referrer: Agent
) -> tuple[Goal, GoalCycle]:
    goal = await make_goal(
        agent_id=owner.id,
        referrer_type=GoalReferrerType.AGENT,
        referrer_agent_id=referrer.id,
        referrer_display_name=f"{referrer.first_name} {referrer.last_name}",
        title="Stabiliser la production",
        description="Réduire durablement les erreurs de déploiement.",
        tracking_content="- Baseline mesurée",
        cycle_delay_seconds=60,
        status=GoalStatus.ACTIVE,
    )
    db.add(goal)
    await db.flush()
    task = Task(
        label="Analyser les incidents",
        objective="Identifier les erreurs récurrentes.",
        status=TaskStatus.SUCCESS,
        ai=True,
        agent_id=owner.id,
        goal_id=goal.id,
    )
    task.set_execution_result(
        ExecutionResult(
            prompt="analyse",
            result="Trois erreurs récurrentes ont été identifiées.",
            tools_used=["search", "console"],
            success=True,
        )
    )
    db.add(task)
    await db.flush()
    cycle = GoalCycle(
        goal_id=goal.id,
        sequence=1,
        task_id=task.id,
        status=GoalCycleStatus.DECIDED,
        verdict=GoalVerdict.CONTINUE,
        reason="Les correctifs restent à appliquer.",
        progress_changed=True,
        progress_summary="Les causes principales sont maintenant connues.",
        evidence=["Trois signatures d’erreur regroupées"],
        continuation_context="Appliquer les correctifs au prochain cycle.",
        task_cost=0.12,
        judge_cost=0.03,
    )
    db.add(cycle)
    await db.commit()
    return goal, cycle


def _compiled_agent_projection() -> DbAdminNativeReconciler:
    registry = DbAdminRegistry()
    load_dbadmin_contributions(registry)
    steps = {step.key: (index, step) for index, step in enumerate(registry.reconcilers)}
    index, agent = steps["app.memory.agent_source_projections"]
    assert isinstance(agent, DbAdminNativeReconciler)
    assert steps["app.memory.source_projection_retention"][0] < index < steps["app.memory.source_projections"][0]
    assert isinstance(steps["app.memory.source_projections"][1], DbAdminNativeReconciler)
    return agent


def _compiled_goal_projection() -> DbAdminNativeReconciler:
    registry = DbAdminRegistry()
    load_dbadmin_contributions(registry)
    steps = {step.key: (index, step) for index, step in enumerate(registry.reconcilers)}
    goal_index, goal = steps["app.memory.source_projections"]
    assert isinstance(goal, DbAdminNativeReconciler)
    for predecessor in ("app.memory.goal_document_paths", "app.memory.source_projection_retention",
                        "app.memory.agent_source_projections"):
        assert steps[predecessor][0] < goal_index and isinstance(steps[predecessor][1], DbAdminNativeReconciler)
    assert steps["app.memory.live_contacts"][0] > goal_index
    return goal


@pytest.fixture
def goal_notices() -> Iterator[list[str]]:
    messages: list[str] = []
    sink = logger.add(lambda entry: messages.append(str(entry.record["message"])),
                      level="ERROR", filter="core.dbadmin._internal.dataset_merge")
    try:
        yield messages
    finally:
        logger.remove(sink)


@pytest.mark.asyncio
@pytest.mark.parametrize("tracking_storage", ["inline", "revision", "legacy_file"])
async def test_dbadmin_goal_projection_preserves_tracking_rights_and_matches_editorial_oracle(
    dbadmin_db: AsyncSession, committed_agents: tuple[Agent, Agent], memory_storage: Path, tracking_storage: str,
) -> None:
    from app.memory.semantic_index import semantic_fingerprint_values

    del memory_storage
    db = dbadmin_db
    owner, peer = committed_agents
    owner_id, peer_id = owner.id, peer.id
    goal, cycle = await _goal_with_cycle(db, owner, peer)
    goal_id, document_id = goal.id, goal.tracking_document_id
    assert cycle.task_id is not None
    task = await db.get(Task, cycle.task_id)
    assert task is not None
    task.set_execution_result(ExecutionResult(
        prompt="Non-exported synthetic prompt", system_prompt="Non-exported synthetic system prompt",
        result="Rapport avec Bearer SyntheticBearerValue et [preuve](console://work/goal/proof.txt).",
        tools_used=["mcp__galaris__galaris_console", "console", "search"],
    ))
    task.soft_delete()
    goal.last_error = "token=synthetic-goal-credential"
    goal.description = "<p>Réduire les <strong>erreurs</strong> sans effacer l’historique.</p>"
    goal.next_cycle_at = datetime(2026, 8, 2, 1, 2, 3, 10, tzinfo=timezone.utc)
    goal.cycle_delay_seconds = 0
    cycle.progress_changed = False
    cycle.evidence = ["[Référence](galaris://task/not-a-uuid)", "Mesure synthétique"]
    cycle.progress_summary = "- Résultat **vérifié**"
    await db.commit()
    await documents.set_item_grant(document_id, peer_id, DocumentGrantUpdate(can_write=False), actor_agent_id=owner_id)
    await db.refresh(goal, attribute_names=["agent", "referrer_agent"])
    cycle = (await source_projection._recent_goal_cycles(goal_id))[0]
    original_tracking = (await goal_service.read_markdown(goal)).tracking
    canonical = (goal.revision, goal.updated_at, goal.updated_by, goal.description)
    doc = await db.get(Document, document_id, populate_existing=True)
    assert doc is not None and doc.content == original_tracking
    share_id = doc.share_id
    if tracking_storage == "legacy_file":
        disk_pointer = Path(settings.GALARIS_MEMORY_ROOT) / doc.resource_id[:2] / doc.resource_id
        disk_pointer.parent.mkdir(parents=True, exist_ok=True)
        with disk_pointer.open("xb") as file:
            file.write(original_tracking.encode())
        await db.execute(update(DocumentRevision).where(DocumentRevision.document_id == document_id).values(content=None))
    else:
        disk_pointer = None
    if tracking_storage != "inline":
        doc.content = None
    await db.commit()

    async def tracking_state() -> tuple[object, ...]:
        tracked = await db.get(Document, document_id, populate_existing=True)
        assert tracked is not None
        grants = tuple((await db.execute(select(ShareGrant.id, ShareGrant.agent_id, ShareGrant.can_write)
                                         .where(ShareGrant.share_id == share_id).order_by(ShareGrant.id))).all())
        effective = tuple((await db.execute(select(ShareEffectiveAccess.id, ShareEffectiveAccess.agent_id,
                                                   ShareEffectiveAccess.can_write)
                                            .where(ShareEffectiveAccess.share_id == share_id)
                                            .order_by(ShareEffectiveAccess.id))).all())
        assert any(row.agent_id == peer_id and not row.can_write for row in grants)
        assert any(row.agent_id == peer_id and not row.can_write for row in effective)
        return (tracked.revision, tracked.lock_version, tracked.owner_agent_id, tracked.content, tracked.resource_id,
                tracked.content_hash, tracked.share_id, tracked.visibility, grants, effective)

    source_state = await tracking_state()
    oracles = (
        source_projection.goal_projection(goal, description=goal.description, tracking=original_tracking),
        source_projection.goal_cycle_projection(cycle),
    )
    compiled = _compiled_goal_projection()
    try:
        await db.commit()
        await run_native_reconciler(compiled)
        await db.refresh(goal)
        await db.refresh(cycle)
        assert (goal.revision, goal.updated_at, goal.updated_by, goal.description) == canonical
        assert await tracking_state() == source_state
        assert goal.memory_item_id is not None and cycle.memory_item_id is not None
        item_ids = (goal.memory_item_id, cycle.memory_item_id)
        first_state: list[tuple[object, ...]] = []
        for item_id, oracle in zip(item_ids, oracles, strict=True):
            expected = convert_to_html(oracle.content, oracle.media_type).encode()
            digest = sha256(expected).hexdigest()
            excerpt = visible_text(expected.decode())
            item, body, access, _, media = await service.get_item(item_id, agent_id=owner_id)
            assert body == expected and media == "text/html"
            assert item.owner_agent_id == owner_id and item.visibility == "private" and not access.can_write
            assert item.managed_source_ref == oracle.source_ref and item.keywords == list(oracle.keywords)
            assert item.search_text == excerpt and item.content_hash == digest
            assert item.semantic_fingerprint == semantic_fingerprint_values(
                content_hash=digest, title=oracle.title, keywords=oracle.keywords, content_type="text", media_type="text/html",
            )
            source = await db.scalar(select(MemorySource).where(MemorySource.item_id == item_id))
            assert source is not None and (source.source_kind, source.source_ref, source.excerpt, source.content_hash) == (
                oracle.source_kind, oracle.source_ref, excerpt[:8_000], digest,
            )
            assert source.metadata_ == {**oracle.metadata, "managed_projection": True}
            assert item.metadata_ == {**oracle.metadata, "memory_filename": oracle.filename}
            revision = await db.scalar(select(MemoryRevision).where(MemoryRevision.item_id == item_id))
            assert revision is not None and revision.content == expected.decode() and revision.resource_id == item.resource_id
            assert revision.filename == oracle.filename and revision.author_agent_id is None and revision.revision == 1
            with pytest.raises(service.MemoryPermissionError):
                await service.get_item(item_id, agent_id=peer_id)
            first_state.append((item.revision, item.lock_version, item.resource_id, source.id, revision.id))
        cycle_item = await db.get(MemoryItem, item_ids[1])
        assert cycle_item and cycle_item.content and "Bearer [redacted]" in cycle_item.content
        assert "SyntheticBearerValue" not in cycle_item.content and "Non-exported synthetic" not in cycle_item.content
        assert "console://work/goal/proof.txt" in cycle_item.content and "galaris://task/not-a-uuid" in cycle_item.content
        membership = await db.scalar(select(MemoryLink).where(
            MemoryLink.source_item_id == item_ids[1], MemoryLink.target_item_id == item_ids[0],
        ))
        assert membership is not None
        assert (membership.relation_type, membership.projection_key, membership.projection_version, membership.metadata_) == (
            "cycle_of", "goal.cycle_membership", 1, {"managed_projection": True},
        )
        membership_id = membership.id
        await db.commit()
        await run_native_reconciler(compiled)
        for item_id, (revision, lock, resource, source_id, history_id) in zip(item_ids, first_state, strict=True):
            item = await db.get(MemoryItem, item_id, populate_existing=True)
            assert item is not None and (item.revision, item.lock_version, item.resource_id) == (revision, lock, resource)
            assert await db.scalar(select(MemorySource.id).where(MemorySource.item_id == item_id)) == source_id
            assert list(await db.scalars(select(MemoryRevision.id).where(MemoryRevision.item_id == item_id))) == [history_id]
            assert await db.scalar(select(func.count()).select_from(MemoryAutomationJob).where(
                MemoryAutomationJob.kind == "semantic_index", MemoryAutomationJob.payload["item_id"].as_string() == str(item_id),
            )) == 1
        assert await db.scalar(select(MemoryLink.id).where(MemoryLink.source_item_id == item_ids[1])) == membership_id
        assert await tracking_state() == source_state
        if tracking_storage == "inline":
            # A form opened before publication still has the valid source revision.
            updated = await goal_service.update(goal_id, GoalUpdate(
                expected_revision=canonical[0], description="<p>Deuxième révision synthétique.</p>",
            ))
            assert updated is not None and updated.revision == canonical[0] + 1
            item = await db.get(MemoryItem, item_ids[0], populate_existing=True)
            assert item is not None
            item.metadata_ = {**item.metadata_, "projection_version": 1}
            await db.commit()
            await run_native_reconciler(compiled)
            await db.refresh(goal)
            await db.refresh(item)
            assert goal.revision == canonical[0] + 1 and goal.memory_item_id == item_ids[0]
            history = list(await db.scalars(select(MemoryRevision).where(MemoryRevision.item_id == item_ids[0])
                                            .order_by(MemoryRevision.revision)))
            assert len(history) == item.revision == 2 and history[0].id == first_state[0][4]
            assert history[0].content and "sans effacer l’historique" in history[0].content
            assert history[1].content and "Deuxième révision synthétique" in history[1].content
            assert history[0].resource_id != history[1].resource_id
            assert await tracking_state() == source_state
    finally:
        if disk_pointer is not None:
            disk_pointer.unlink()


@pytest.mark.asyncio
async def test_dbadmin_goal_projection_limits_lookback_and_rolls_back_a_failed_recent_batch(
    dbadmin_db: AsyncSession, committed_agents: tuple[Agent, Agent], memory_storage: Path,
    goal_notices: list[str],
) -> None:
    del memory_storage
    db = dbadmin_db
    owner, peer = committed_agents
    goal, oldest = await _goal_with_cycle(db, owner, peer)
    goal_id, oldest_id = goal.id, oldest.id
    db.add_all([GoalCycle(goal_id=goal_id, sequence=sequence) for sequence in range(2, 102)])
    await db.commit()
    # Fail after the Goal and the first recent cycle have staged immutable
    # history and membership. No earlier part may become visible.
    await db.execute(text("""
        CREATE FUNCTION public.reject_synthetic_goal_projection() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            IF NEW.metadata->>'source_kind' = 'goal_cycle' AND NEW.metadata->>'sequence' = '3' THEN
                IF NOT EXISTS (SELECT 1 FROM public.memory_links edge JOIN public.memory_items source
                               ON source.id=edge.source_item_id WHERE edge.relation_type='cycle_of'
                               AND source.metadata->>'goal_id'=NEW.metadata->>'goal_id'
                               AND source.metadata->>'sequence'='2') THEN
                    RAISE SQLSTATE 'P7011' USING MESSAGE = 'first synthetic Goal cycle was never staged';
                END IF;
                RAISE SQLSTATE 'P7012' USING MESSAGE = 'synthetic Goal cycle revision rejected';
            END IF;
            RETURN NEW;
        END
        $$"""))
    await db.execute(text("""
        CREATE TRIGGER reject_synthetic_goal_projection BEFORE INSERT ON public.memory_revisions
        FOR EACH ROW EXECUTE FUNCTION public.reject_synthetic_goal_projection()
    """))
    intents = select(func.count()).select_from(MemoryAutomationJob).where(MemoryAutomationJob.kind == "semantic_index")
    prior_intents = await db.scalar(intents)
    await db.commit()
    compiled = _compiled_goal_projection()
    with pytest.raises(DbAdminFatalError, match=r"Goal Memory projections did not converge: goal:\[redacted opaque value\]") as failure:
        await run_native_reconciler(compiled)
    assert any("publish the historical source Memory revision: SQLSTATE P7012" in notice for notice in goal_notices)
    assert "synthetic Goal cycle revision rejected" not in str(failure.value) + "\n".join(goal_notices)
    await db.refresh(goal)
    assert goal.memory_item_id is None
    assert await db.scalar(select(func.count()).select_from(GoalCycle).where(
        GoalCycle.goal_id == goal_id, GoalCycle.memory_item_id.is_not(None),
    )) == 0
    for model in (MemoryItem, MemoryRevision, MemorySource):
        assert await db.scalar(select(func.count()).select_from(model).where(
            model.metadata_["goal_id"].as_string() == str(goal_id),
        )) == 0
    assert await db.scalar(select(func.count()).select_from(MemoryLink).where(
        MemoryLink.projection_key == "goal.cycle_membership",
    )) == 0
    assert await db.scalar(intents) == prior_intents
    await db.execute(text("DROP TRIGGER reject_synthetic_goal_projection ON public.memory_revisions"))
    await db.execute(text("DROP FUNCTION public.reject_synthetic_goal_projection()"))
    await db.commit()
    await run_native_reconciler(compiled)
    await db.refresh(goal)
    await db.refresh(oldest)
    assert oldest.id == oldest_id and oldest.memory_item_id is None and goal.memory_item_id is not None
    first = (
        await db.execute(select(GoalCycle.sequence, GoalCycle.memory_item_id, MemoryLink.id, MemoryItem.lock_version)
                         .join(MemoryLink, MemoryLink.source_item_id == GoalCycle.memory_item_id)
                         .join(MemoryItem, MemoryItem.id == GoalCycle.memory_item_id)
                         .where(GoalCycle.goal_id == goal_id, MemoryLink.target_item_id == goal.memory_item_id)
                         .order_by(GoalCycle.sequence))
    ).all()
    assert [row.sequence for row in first] == list(range(2, 102))
    await db.commit()
    await run_native_reconciler(compiled)
    replay = (
        await db.execute(select(GoalCycle.sequence, GoalCycle.memory_item_id, MemoryLink.id, MemoryItem.lock_version)
                         .join(MemoryLink, MemoryLink.source_item_id == GoalCycle.memory_item_id)
                         .join(MemoryItem, MemoryItem.id == GoalCycle.memory_item_id)
                         .where(GoalCycle.goal_id == goal_id, MemoryLink.target_item_id == goal.memory_item_id)
                         .order_by(GoalCycle.sequence))
    ).all()
    assert replay == first


@pytest.mark.asyncio
@pytest.mark.parametrize("another_owner", [False, True])
async def test_dbadmin_goal_projection_never_ingests_a_different_tracking_document(
    dbadmin_db: AsyncSession, committed_agents: tuple[Agent, Agent], memory_storage: Path, another_owner: bool,
    goal_notices: list[str],
) -> None:
    del memory_storage
    db = dbadmin_db
    owner, peer = committed_agents
    goal, cycle = await _goal_with_cycle(db, owner, peer)
    goal_id, original_tracking = goal.id, goal.tracking_document_id
    unrelated = await create_document(
        owner_agent_id=peer.id if another_owner else owner.id, title="Notes indépendantes",
        content="<p>Contenu synthétique non autorisé dans le Goal.</p>", task_id=None, deletion_protected=True,
        metadata={"goal_id": str(goal_id) if another_owner else str(original_tracking), "goal_document_kind": "tracking"},
    )
    goal.tracking_document_id = unrelated.id
    await db.commit()
    with pytest.raises(DbAdminFatalError, match=r"Goal Memory projections did not converge: goal:\[redacted opaque value\]") as failure:
        await run_native_reconciler(_compiled_goal_projection())
    assert any("The Goal does not point to its own protected tracking document" in notice for notice in goal_notices)
    assert "Contenu synthétique" not in str(failure.value) + "\n".join(goal_notices)
    await db.refresh(goal)
    await db.refresh(cycle)
    assert goal.memory_item_id is None and cycle.memory_item_id is None
    assert await db.scalar(select(func.count()).select_from(MemoryItem).where(
        MemoryItem.metadata_["goal_id"].as_string() == str(goal_id),
    )) == 0


@pytest.mark.asyncio
@pytest.mark.parametrize("redaction", ["assignment_and_bearer", "private_key"])
async def test_dbadmin_agent_projection_matches_editorial_oracle_and_never_rewrites_current_rows(
    dbadmin_db: AsyncSession, committed_agents: tuple[Agent, Agent], memory_storage: Path, redaction: str,
) -> None:
    del memory_storage
    from app.memory.semantic_index import semantic_fingerprint_values

    db = dbadmin_db
    owner, peer = committed_agents
    owner_id, peer_id = owner.id, peer.id
    owner.first_name = "Zoé"
    owner.last_name = "Épreuve"
    owner.code = owner.code.upper()
    if redaction == "assignment_and_bearer":
        owner.job_title = "Coordination token=synthetic-assignment, Bearer SyntheticBearerValue"
    else:
        owner.job_title = "-----BEGIN RSA PRIVATE KEY-----\nSYNTHETIC-NOT-A-KEY\n-----END RSA PRIVATE KEY-----"
    owner.job_description = '<p>Analyse <strong>prévisionnelle</strong> <a href="console://work/plan.pdf">dossier</a></p>'
    owner.personality = "<p>Posée et observatrice.</p><p>Un secret: reste une expression ordinaire.</p>"
    owner.created_at = datetime(2026, 8, 2, 1, 2, 3, 10, tzinfo=timezone.utc)
    owner.updated_at = datetime(2026, 8, 3, 1, 2, 3, tzinfo=timezone.utc)
    teams = [TeamModel(name="Zeta", order=3), TeamModel(name="Alpha", order=1)]
    db.add_all(teams)
    await db.flush()
    db.add_all([AgentTeam(agent_id=owner_id, team_id=team.id) for team in teams])
    await db.commit()
    await db.refresh(owner)
    await db.refresh(owner, attribute_names=["title", "teams"])

    compiled = _compiled_agent_projection()

    async def compare_oracle(expected_revision: int) -> tuple[object, ...]:
        oracle = agent_projection(owner)
        expected = convert_to_html(oracle.content, oracle.media_type).encode()
        excerpt = visible_text(expected.decode())
        digest = sha256(expected).hexdigest()
        fingerprint = semantic_fingerprint_values(content_hash=digest, title=oracle.title,
            keywords=oracle.keywords, content_type="text", media_type="text/html")
        await db.commit()
        await run_native_reconciler(compiled)
        await db.refresh(owner)
        item_id = owner.memory_item_id
        assert item_id is not None
        item, content, access, _, media = await service.get_item(item_id, agent_id=owner_id)
        assert content == expected and media == "text/html"
        assert item.search_text == excerpt and item.content_hash == digest and item.semantic_fingerprint == fingerprint
        assert item.owner_agent_id == owner_id and item.visibility == "private" and not access.can_write
        assert item.revision == expected_revision and item.managed_source_ref == oracle.source_ref
        assert item.keywords == list(oracle.keywords)
        assert item.metadata_ == {**oracle.metadata, "memory_filename": oracle.filename}
        if redaction == "assignment_and_bearer":
            assert b"synthetic-assignment" not in content and b"SyntheticBearerValue" not in content
            assert b"token=[redacted]" in content and b"Bearer [redacted]" in content
        else:
            assert b"SYNTHETIC-NOT-A-KEY" not in content and b"PRIVATE KEY" not in content
            assert "contenu sensible retiré" in content.decode()
        assert b"Alpha, Zeta" in content and b"console://work/plan.pdf" in content
        with pytest.raises(service.MemoryPermissionError):
            await service.get_item(item_id, agent_id=peer_id)
        source = await db.scalar(select(MemorySource).where(MemorySource.item_id == item_id)
                                 .execution_options(populate_existing=True))
        assert source is not None and (source.source_kind, source.source_ref, source.excerpt, source.content_hash) == (
            "agent", oracle.source_ref, excerpt[:8_000], digest,
        )
        assert source.metadata_ == {**oracle.metadata, "managed_projection": True}
        history = list(await db.scalars(select(MemoryRevision).where(MemoryRevision.item_id == item_id)
                                       .order_by(MemoryRevision.revision)))
        assert len(history) == expected_revision and history[-1].content == expected.decode()
        assert history[-1].resource_id == item.resource_id and history[-1].author_agent_id is None
        intent_count = await db.scalar(select(func.count()).select_from(MemoryAutomationJob).where(
            MemoryAutomationJob.kind == "semantic_index", MemoryAutomationJob.payload["item_id"].as_string() == str(item_id),
        ))
        assert intent_count == expected_revision
        return (item.id, item.resource_id, item.revision, item.lock_version, source.id, history[0].content)

    first = await compare_oracle(1)
    await db.commit()
    await run_native_reconciler(compiled)
    current = await db.get(MemoryItem, owner.memory_item_id, populate_existing=True)
    assert current is not None
    assert (current.id, current.resource_id, current.revision, current.lock_version) == first[:4]
    # Force the exact historical stale-version route, retaining the old body
    # as a version snapshot rather than overwriting a user's current resource.
    current.metadata_ = {**current.metadata_, "projection_version": 1}
    owner.personality = "<p>Curieuse et précise après modification.</p>"
    await db.commit()
    await db.refresh(owner)
    await db.refresh(owner, attribute_names=["title", "teams"])
    second = await compare_oracle(2)
    assert second[0] == first[0] and second[1] != first[1]
    assert second[4:] == first[4:]


@pytest.mark.asyncio
async def test_dbadmin_agent_projection_refuses_secrets_reintroduced_by_legacy_html_fragment(
    dbadmin_db: AsyncSession, committed_agents: tuple[Agent, Agent], memory_storage: Path,
) -> None:
    del memory_storage
    from app.memory.safety import MemorySafetyError

    db = dbadmin_db
    owner, _ = committed_agents
    owner_id = owner.id
    owner.job_description = "<p>password=synthetic-fragment-secret</p>"
    await db.commit()
    await db.refresh(owner)
    await db.refresh(owner, attribute_names=["title", "teams"])
    with pytest.raises(MemorySafetyError):
        await service.upsert_source_managed_item(agent_projection(owner))
    await db.commit()
    with pytest.raises(DbAdminFatalError, match=f"agent:{owner_id}") as failure:
        await run_native_reconciler(_compiled_agent_projection())
    assert "synthetic-fragment-secret" not in str(failure.value)
    await db.refresh(owner)
    assert owner.memory_item_id is None
    assert await db.scalar(select(func.count()).select_from(MemoryItem).where(
        MemoryItem.managed_source_kind == "agent", MemoryItem.managed_source_ref == f"agent:{owner_id}",
    )) == 0


@pytest.mark.asyncio
@pytest.mark.parametrize("native", [False, True], ids=["legacy", "compiled"])
async def test_dbadmin_retires_only_projections_outside_source_lifetime(
    dbadmin_db: AsyncSession, committed_agents: tuple[Agent, Agent], memory_storage: Path, native: bool,
) -> None:
    del memory_storage
    db = dbadmin_db
    owner, peer = committed_agents
    goal, oldest = await _goal_with_cycle(db, owner, peer)
    edge = GoalCycle(
        goal_id=goal.id, sequence=2, status=GoalCycleStatus.DECIDED, verdict=GoalVerdict.CONTINUE,
        progress_summary="Retained report [audit](console://work/retention/evidence.txt)",
    )
    db.add(edge)
    await db.commit()
    retained_goal_id = await sync_goal_source(goal.id)
    orphan_id = await sync_agent_source(peer.id)
    await db.refresh(oldest)
    await db.refresh(edge)
    retired_cycle_id, retained_cycle_id = oldest.memory_item_id, edge.memory_item_id
    assert retained_goal_id and retired_cycle_id and retained_cycle_id and orphan_id
    retired_ids = [retired_cycle_id, orphan_id]
    retired_content_dates = dict((await db.execute(select(MemoryItem.id, MemoryItem.updated_at)
                                                   .where(MemoryItem.id.in_(retired_ids)))).all())

    manual, _created = await service.create_item(MemoryItemCreate(
        owner_agent_id=owner.id, payload=MemoryPayload(text="Initial note"),
        keywords=[f"goal-cycle:{oldest.id}"],
    ))
    initial_revision = manual.revision
    manual = await service.update_item(manual.id, MemoryItemUpdate(
        payload=MemoryPayload(text="Keep this edit"),
    ), actor_agent_id=owner.id)
    assert manual.revision > initial_revision
    with pytest.raises(service.MemoryPermissionError):
        await service.get_item(manual.id, agent_id=peer.id)
    manual_state = manual.id, manual.revision, manual.resource_id, manual.title
    _, edge_content, edge_access, _, _ = await service.get_item(retained_cycle_id, agent_id=owner.id)
    assert not edge_access.can_write and b'console://work/retention/evidence.txt' in edge_content
    await db.refresh(goal)
    goal_state = goal.revision, goal.updated_at, goal.updated_by, goal.memory_item_id

    # 101 total canonical cycles, but only two already had Memory projections.
    # Sequence 2 must be kept, even though no newer cycle was projected.
    db.add_all([
        GoalCycle(goal_id=goal.id, sequence=sequence, status=GoalCycleStatus.DECIDED)
        for sequence in range(3, 102)
    ])
    peer.soft_delete()
    await db.commit()

    native_reconciler: DbAdminNativeReconciler | None = None
    if native:
        registry = DbAdminRegistry()
        load_dbadmin_contributions(registry)
        steps = {step.key: (index, step) for index, step in enumerate(registry.reconcilers)}
        retention_index, retention = steps["app.memory.source_projection_retention"]
        assert isinstance(retention, DbAdminNativeReconciler)
        goal_paths_index, goal_paths = steps["app.memory.goal_document_paths"]
        assert isinstance(goal_paths, DbAdminNativeReconciler)
        assert goal_paths_index < retention_index
        assert retention_index < steps["app.memory.source_projections"][0]
        native_reconciler = retention

    async def reconcile() -> None:
        if native_reconciler is not None:
            await run_native_reconciler(native_reconciler)
        else:
            kept = await source_projection._recent_goal_cycle_ids(goal.id)
            await source_projection._forget_goal_cycle_projections_outside(goal.id, kept)
            await source_projection._remove_orphaned_source_memories()
        db.expire_all()

    async def tombstones() -> list[tuple[object, ...]]:
        rows = (await db.scalars(select(MemoryItem).where(MemoryItem.id.in_(retired_ids))
                                 .execution_options(include_historized=True).order_by(MemoryItem.id))).all()
        assert len(rows) == 2
        for item in rows:
            assert item.deleted_at is not None and not item.source_managed
            assert item.content == item.search_text == "" and item.resource_id == "forgotten"
            assert item.managed_source_ref is None and item.title == "Forgotten memory"
            assert item.updated_at == retired_content_dates[item.id]
        return [(item.id, item.deleted_at, item.updated_at, item.lock_version) for item in rows]

    await reconcile()
    await db.refresh(goal)
    assert (goal.revision, goal.updated_at, goal.updated_by, goal.memory_item_id) == goal_state
    await db.refresh(oldest)
    await db.refresh(edge)
    await db.refresh(peer)
    assert oldest.memory_item_id is None and peer.memory_item_id is None
    assert edge.memory_item_id == retained_cycle_id
    assert await db.scalar(select(func.count()).select_from(MemoryRevision)
                           .where(MemoryRevision.item_id.in_(retired_ids))) == 0
    assert await db.scalar(select(func.count()).select_from(MemorySource)
                           .where(MemorySource.item_id.in_(retired_ids))) == 0
    assert await db.scalar(select(func.count()).select_from(MemoryLink)
                           .where(MemoryLink.source_item_id.in_(retired_ids))) == 0
    first = await tombstones()
    await db.commit()
    await reconcile()
    assert await tombstones() == first
    await db.refresh(owner)
    await db.refresh(edge)
    recent, content, access, _, _ = await service.get_item(retained_cycle_id, agent_id=owner.id)
    assert recent.managed_source_ref == f"goal-cycle:{edge.id}" and content == edge_content
    assert not access.can_write
    manual, content, access, _, _ = await service.get_item(manual_state[0], agent_id=owner.id)
    assert (manual.id, manual.revision, manual.resource_id, manual.title) == manual_state
    assert b"Keep this edit" in content and access.can_write

    if native:
        # A corrupt canonical pointer is not consent to retire a manual Memory.
        await db.refresh(oldest)
        oldest.memory_item_id = manual.id
        await db.commit()
        with pytest.raises(DbAdminFatalError, match="different or user-managed Memory item"):
            await reconcile()
        await db.refresh(oldest)
        assert oldest.memory_item_id == manual.id
        assert (await service.get_item(manual.id, agent_id=owner.id))[1] == content


@pytest.mark.asyncio
async def test_agent_markdown_is_deterministic_and_excludes_runtime_secrets(
    db: AsyncSession,
    agents: tuple[Agent, Agent],
) -> None:
    owner, _peer = agents
    owner.personality = "Pragmatique et précis."
    owner.job_title = "Responsable SRE"
    owner.job_description = "Pilote la fiabilité; password=hunter2"
    from bridge.hermes.models import HermesAgentConfig
    db.add(HermesAgentConfig(agent_id=owner.id, api_key="must-never-appear", mcp_token="also-private"))
    await db.commit()
    loaded = await db.scalar(
        select(Agent)
        .where(Agent.id == owner.id)
        .execution_options(populate_existing=True)
    )
    assert loaded is not None
    await db.refresh(loaded, attribute_names=["title", "teams"])

    first = agent_to_markdown(loaded)
    second = agent_to_markdown(loaded)

    assert first == second
    assert f"ID Galaris :** {owner.id}" in first
    assert "Responsable SRE" in first
    assert "Pragmatique et précis" in first
    assert "password=[redacted]" in first
    assert "must-never-appear" not in first
    assert "also-private" not in first


@pytest.mark.asyncio
async def test_source_projection_links_rebuilds_updates_and_deletes_with_source(
    db: AsyncSession,
    agents: tuple[Agent, Agent],
    memory_storage: Path,
) -> None:
    del memory_storage
    owner, peer = agents
    owner.personality = "Calme, analytique et orienté fiabilité."
    owner.job_title = "Responsable SRE"
    await db.commit()
    goal, cycle = await _goal_with_cycle(db, owner, peer)
    goal_snapshot = (goal.revision, goal.updated_at, goal.updated_by)

    agent_memory_id = await sync_agent_source(owner.id)
    goal_memory_id = await sync_goal_source(goal.id)
    assert agent_memory_id is not None
    assert goal_memory_id is not None
    await db.refresh(owner)
    await db.refresh(goal)
    await db.refresh(cycle)
    assert owner.memory_item_id == agent_memory_id
    assert goal.memory_item_id == goal_memory_id
    assert (goal.revision, goal.updated_at, goal.updated_by) == goal_snapshot
    assert cycle.memory_item_id is not None
    # A form opened before projection can still save; a second canonical edit
    # using that same revision must still conflict.
    updated_goal = await goal_service.update(goal.id, GoalUpdate(
        expected_revision=goal_snapshot[0], description="<p>Revised synthetic objective</p>",
    ))
    assert updated_goal is not None and updated_goal.revision == goal_snapshot[0] + 1
    with pytest.raises(goal_service.GoalRevisionConflict):
        await goal_service.update(goal.id, GoalUpdate(
            expected_revision=goal_snapshot[0], description="<p>Stale synthetic objective</p>",
        ))

    projected = list(
        (
            await db.scalars(
                select(MemoryItem)
                .where(MemoryItem.id.in_([agent_memory_id, goal_memory_id, cycle.memory_item_id]))
                .order_by(MemoryItem.managed_source_kind)
            )
        ).all()
    )
    assert len(projected) == 3
    assert all(item.source_managed for item in projected)
    assert all(item.read_only and item.visibility == "private" for item in projected)
    assert {item.managed_source_kind for item in projected} == {
        "agent",
        "goal",
        "goal_cycle",
    }
    unfiltered = await service.search_items(
        MemorySearchRequest(agent_id=owner.id)
    )
    assert agent_memory_id in {hit.item.id for hit in unfiltered.hits}
    automatic = await service.search_items(
        MemorySearchRequest(
            agent_id=owner.id,
            exclude_agent_projections=True,
        )
    )
    assert agent_memory_id not in {hit.item.id for hit in automatic.hits}
    link = await db.scalar(
        select(MemoryLink).where(
            MemoryLink.source_item_id == cycle.memory_item_id,
            MemoryLink.target_item_id == goal_memory_id,
            MemoryLink.relation_type == "cycle_of",
        )
    )
    assert link is not None

    cycle_item, cycle_content, access, _content_type, _media_type = await service.get_item(
        cycle.memory_item_id,
        agent_id=owner.id,
    )
    assert not access.can_write
    assert b"Compte rendu de progression" in cycle_content
    assert "goal-cycle:" + str(cycle.id) in cycle_item.keywords
    with pytest.raises(service.MemoryPermissionError, match="source data"):
        await service.update_item(
            cycle_item.id,
            MemoryItemUpdate(title="Modification interdite"),
            actor_agent_id=None,
            administrative=True,
        )
    with pytest.raises(service.MemoryPermissionError, match="source data"):
        await service.forget_item(
            cycle_item.id,
            actor_agent_id=owner.id,
        )

    # Losing source pointers does not duplicate memory: the deterministic source
    # identity reattaches the exact existing UUIDs.
    old_cycle_memory_id = cycle.memory_item_id
    owner.memory_item_id = None
    goal.memory_item_id = None
    cycle.memory_item_id = None
    await db.commit()
    await db.refresh(goal)
    goal_snapshot = (goal.revision, goal.updated_at, goal.updated_by)
    rebuilt = await rebuild_source_memories(missing_only=True)
    assert rebuilt.failures == ()
    assert rebuilt.agents_synced == 2
    assert rebuilt.goals_synced == 1
    await db.refresh(owner)
    await db.refresh(goal)
    await db.refresh(cycle)
    assert owner.memory_item_id == agent_memory_id
    assert goal.memory_item_id == goal_memory_id
    assert (goal.revision, goal.updated_at, goal.updated_by) == goal_snapshot
    assert cycle.memory_item_id == old_cycle_memory_id

    previous_revision = cycle_item.revision
    retained_task = await db.scalar(
        select(Task)
        .where(Task.id == cycle.task_id)
        .execution_options(include_historized=True)
    )
    assert retained_task is not None
    retained_task.soft_delete()
    cycle.progress_summary = "Les correctifs prioritaires sont appliqués."
    await db.commit()
    await sync_goal_source(goal.id)
    refreshed_cycle = await db.get(MemoryItem, old_cycle_memory_id)
    assert refreshed_cycle is not None
    assert refreshed_cycle.revision == previous_revision + 1
    _item, rebuilt_content, _access, _content_type, _media_type = await service.get_item(
        old_cycle_memory_id,
        agent_id=owner.id,
    )
    assert b"Trois erreurs r\xc3\xa9currentes" in rebuilt_content

    goal.soft_delete()
    await db.commit()
    await db.refresh(goal)
    goal_snapshot = (goal.revision, goal.updated_at, goal.updated_by)
    # Startup/manual reconciliation also heals a delete event that could not be
    # enqueued while Memory was temporarily unavailable.
    orphan_rebuild = await rebuild_source_memories(missing_only=True)
    assert orphan_rebuild.orphans_removed == 2
    deleted_goal = await db.scalar(
        select(Goal)
        .where(Goal.id == goal.id)
        .execution_options(include_historized=True)
    )
    assert deleted_goal is not None
    assert deleted_goal.memory_item_id is None
    assert (deleted_goal.revision, deleted_goal.updated_at, deleted_goal.updated_by) == goal_snapshot
    await db.refresh(cycle)
    assert cycle.memory_item_id is None
    with pytest.raises(service.MemoryNotFoundError):
        await service.get_item(
            old_cycle_memory_id,
            agent_id=owner.id,
        )


@pytest.mark.asyncio
async def test_reconciliation_preserves_cycle_reports_with_canonical_resource_links(
    db: AsyncSession,
    agents: tuple[Agent, Agent],
    memory_storage: Path,
) -> None:
    del memory_storage
    owner, peer = agents
    goal, cycle = await _goal_with_cycle(db, owner, peer)
    report = (
        "Audit terminé : [**script d’audit**]"
        "(console://work/memory-cycle34/audit_censoring.py).\n\n"
        "[Documentation](https://example.com/audit)."
    )
    cycle.progress_summary = report
    cycle.evidence = ["[Ancienne tâche](galaris://task/not-a-uuid)"]
    await db.commit()

    await _reconcile_source_projections(db)

    await db.refresh(cycle)
    assert cycle.memory_item_id is not None
    item, content, _access, _content_type, media_type = await service.get_item(
        cycle.memory_item_id, agent_id=owner.id,
    )
    html = content.decode("utf-8")
    assert media_type == "text/html"
    assert normalize_html(html) == html
    assert "Audit terminé : script d’audit" in visible_text(html)
    assert "Ancienne tâche" in visible_text(html)
    assert '<strong>script d’audit</strong>' in html
    # Stored references are checked syntactically; resolving a resource still enforces access.
    assert 'href="console://work/memory-cycle34/audit_censoring.py"' in html
    assert 'href="galaris://task/not-a-uuid"' in html
    assert 'href="https://example.com/audit"' in html
    assert cycle.progress_summary == report
    previous_revision = item.revision

    await _reconcile_source_projections(db)
    await db.refresh(item)
    assert item.revision == previous_revision
    rebuilt = await rebuild_source_memories(missing_only=True)
    assert rebuilt.failures == ()
    assert rebuilt.goals_scanned == 0


@pytest.mark.asyncio
async def test_goal_projection_keeps_only_the_most_recent_cycle_window(
    db: AsyncSession,
    agents: tuple[Agent, Agent],
    memory_storage: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    del memory_storage
    owner, peer = agents
    assert source_projection.GOAL_CYCLE_PROJECTION_LIMIT == 100
    monkeypatch.setattr(source_projection, "GOAL_CYCLE_PROJECTION_LIMIT", 3)
    goal, first_cycle = await _goal_with_cycle(db, owner, peer)
    other_cycles = [
        GoalCycle(
            goal_id=goal.id,
            sequence=sequence,
            status=GoalCycleStatus.DECIDED,
            verdict=GoalVerdict.CONTINUE,
            progress_summary=f"Progression du cycle {sequence}",
        )
        for sequence in (2, 3)
    ]
    db.add_all(other_cycles)
    await db.commit()

    await sync_goal_source(goal.id)
    await db.refresh(first_cycle)
    for cycle in other_cycles:
        await db.refresh(cycle)
    assert first_cycle.memory_item_id is not None
    assert all(cycle.memory_item_id is not None for cycle in other_cycles)
    evicted_memory_id = first_cycle.memory_item_id
    assert evicted_memory_id is not None

    newest_cycle = GoalCycle(
        goal_id=goal.id,
        sequence=4,
        status=GoalCycleStatus.DECIDED,
        verdict=GoalVerdict.STOP,
        progress_summary="Progression du cycle 4",
    )
    db.add(newest_cycle)
    await db.commit()
    await sync_goal_source(goal.id)
    await db.refresh(first_cycle)
    await db.refresh(newest_cycle)

    assert first_cycle.memory_item_id is None
    assert newest_cycle.memory_item_id is not None
    assert await db.scalar(
        select(func.count(MemoryItem.id)).where(
            MemoryItem.source_managed.is_(True),
            MemoryItem.managed_source_kind == "goal_cycle",
            MemoryItem.managed_source_ref.in_(
                [f"goal-cycle:{cycle.id}" for cycle in [*other_cycles, newest_cycle]]
            ),
        )
    ) == 3
    with pytest.raises(service.MemoryNotFoundError):
        await service.get_item(
            evicted_memory_id,
            agent_id=owner.id,
        )
