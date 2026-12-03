"""Reconcile legacy deadlines atomically without reviving closed authorizations."""

from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest
from sqlalchemy import text

from app.agent.models import Agent, Title
from app.mcp.models import AgentMcpToken
from app.messenger.models import Interaction
from app.services.authorization_models import ActionAuthorization, RuntimeRunGrant
from core.dbadmin import DbAdminRegistry
from core.dbadmin.actions import run_reconcilers
from core.user import UserModel


@pytest.mark.asyncio
async def test_dbadmin_retains_only_open_authorizations_and_their_eligible_references(dbadmin_db):
    db = dbadmin_db
    owner = UserModel(email="synthetic-deadline-upgrade@example.test", hashed_password="unused", is_active=True)
    title = Title(label="Synthetic deadline migration", gender="X")
    agent = Agent(
        user=owner, title=title, code="synthetic-deadline-upgrade", first_name="Synthetic",
        last_name="Deadline", agent_driver="internal",
    )
    db.add(agent)
    await db.flush()
    token = AgentMcpToken(agent_id=agent.id, token_encrypted="synthetic-unused", token_hash="a" * 64)
    db.add(token)
    await db.flush()

    before = datetime.now(timezone.utc) - timedelta(days=1)
    after = before + timedelta(days=2)
    states = (
        ("pending", after, "PENDING", True, "task", (None, None, None)),
        ("approved", after, "PROCESSING", True, "task", (None, None, None)),
        ("pending", before, "PENDING", True, "task", (before, after, after)),
        ("denied", after, "PENDING", True, "task", (after, after, after)),
        ("pending", after, "RESOLVED", False, "task", (None, after, after)),
        ("pending", after, "PENDING", True, "conversation", (None, None, after)),
        ("pending", None, "PENDING", True, "task", (None, after, after)),
    )
    expected = {}
    for index, (status, deadline, choice_status, active, context, retained) in enumerate(states):
        id_text = f"synthetic-deadline-{index}"
        context_key = f"{context}:{uuid4()}"
        choice = Interaction(
            id=uuid4(), reference=f"DBADMIN{index}", kind="tool_action_authorization",
            status=choice_status, title="Synthetic authorization", expires_at=after,
        )
        grant = RuntimeRunGrant(
            id=uuid4(), agent_id=agent.id, token_id=token.id, credential_hash=str(index) * 64,
            runtime="internal", run_key=uuid4(), context_key=context_key,
            target_ref="synthetic", target_revision="1", active=active, expires_at=after,
        )
        db.add_all([choice, grant])
        await db.flush()
        db.add(ActionAuthorization(
            operation_key=id_text, agent_id=agent.id, approver_user_id=owner.id, source="runtime",
            capability_kind="tool", capability_name="synthetic_tool", runtime="internal",
            context_key=context_key, fingerprint="b" * 64, configuration_fingerprint="c" * 64,
            policy_source="test", mode="ask", status=status, policy_version=1, preview="Synthetic",
            interaction_id=choice.id, runtime_grant_id=grant.id, expires_at=deadline,
        ))
        expected[id_text] = (status, choice_status, active, *retained)
    await db.commit()
    registry = DbAdminRegistry()
    registry.register_native_reconcilers("app.services")

    async def evidence():
        return (await db.execute(text("""
            SELECT a.operation_key, a.status, c.status, g.active, a.expires_at, c.expires_at, g.expires_at,
                   a.xmin::text, c.xmin::text, g.xmin::text
            FROM service_action_authorizations a
            JOIN messenger_interactions c ON c.id = a.interaction_id
            JOIN runtime_run_grants g ON g.id = a.runtime_grant_id
            WHERE a.operation_key LIKE 'synthetic-deadline-%' ORDER BY a.operation_key
        """))).all()

    initial = await evidence()
    await db.execute(text("""
        CREATE FUNCTION public.reject_synthetic_deadline_migration() RETURNS trigger LANGUAGE plpgsql
        AS $$ BEGIN RAISE EXCEPTION 'Synthetic DbAdmin failure'; END; $$
    """))
    await db.execute(text("""
        CREATE TRIGGER reject_synthetic_deadline BEFORE UPDATE OF expires_at
        ON public.service_action_authorizations FOR EACH ROW
        WHEN (OLD.operation_key = 'synthetic-deadline-0')
        EXECUTE FUNCTION public.reject_synthetic_deadline_migration()
    """))
    await db.commit()
    issues = await run_reconcilers(registry)
    assert len(issues) == 1 and issues[0].fatal
    assert issues[0].object_name == "app.services.keep_open_action_authorizations"
    assert await evidence() == initial

    await db.execute(text("DROP TRIGGER reject_synthetic_deadline ON public.service_action_authorizations"))
    await db.commit()
    assert not await run_reconcilers(registry)
    migrated = await evidence()
    assert {row[0]: tuple(row[1:7]) for row in migrated} == expected

    assert not await run_reconcilers(registry)
    assert await evidence() == migrated
