from core.dbadmin import DbAdminActionStatus, DbAdminPhase, DbAdminRegistry, SchemaTransitionSet
from core.dbadmin.contracts import RequiredColumnTransition

from app.agent.dbadmin import register_dbadmin

import pytest
from sqlalchemy import delete, select, text, update
from app.agent.models import Agent, AgentGroup, Title
from app.agent.models import AgentTeam
from core.database import NativePostgresError, run_postgres_command
from core.dbadmin.actions import run_actions, stage_actions, validate_open_actions
from core.dbadmin.models import DbAdminActionRecord
from core.user import UserModel


@pytest.mark.asyncio
async def test_fresh_database_has_initial_titles_and_initialization_is_idempotent(dbadmin_db):
    db = dbadmin_db
    expected = {("agent_titles.mr", "M"), ("agent_titles.ms", "F")}
    # The real DbAdmin startup of the isolated PostgreSQL database seeds these rows.
    assert set((await db.execute(select(Title.label, Title.gender))).tuples()) == expected
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    initial_delta = SchemaTransitionSet(added_tables=frozenset({"titles"}))

    await db.execute(delete(Title))
    await db.commit()
    await stage_actions(registry, initial_delta)
    # An interruption after expansion can remove the table-creation delta.
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert not issues and results[0].status is DbAdminActionStatus.APPLIED
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, initial_delta)
    assert not issues and results[0].status is DbAdminActionStatus.ALREADY_SATISFIED
    rows = list((await db.execute(select(Title.label, Title.gender))).tuples())
    assert len(rows) == 2 and set(rows) == expected


@pytest.mark.asyncio
@pytest.mark.parametrize("previously_initialized", [False, True])
async def test_later_sync_preserves_edited_deleted_and_custom_titles_even_when_all_are_removed(dbadmin_db, previously_initialized):
    db = dbadmin_db
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    if not previously_initialized:
        # An existing installation predating these defaults has no action journal.
        await db.execute(delete(DbAdminActionRecord).where(DbAdminActionRecord.key == "app.agent.initial_titles"))
    await db.execute(update(Title).where(Title.label == "agent_titles.mr").values(label="Custom title", gender="F"))
    await db.execute(delete(Title).where(Title.label == "agent_titles.ms"))
    db.add(Title(label="Another title", gender="M"))
    await db.commit()
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert not results and not issues
    assert set((await db.execute(select(Title.label, Title.gender))).tuples()) == {
        ("Custom title", "F"), ("Another title", "M"),
    }

    await db.execute(delete(Title))
    await db.commit()
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert not results and not issues
    assert list(await db.scalars(select(Title))) == []


@pytest.mark.asyncio
@pytest.mark.parametrize(("history", "delta"), [
    ("absent", SchemaTransitionSet(added_tables=frozenset({"agent_teams"}))),
    ("legacy_pending", SchemaTransitionSet(removed_columns=frozenset({"agents.group_id"}))),
    ("completed", SchemaTransitionSet(removed_columns=frozenset({"agents.group_id"}))),
])
async def test_legacy_group_transfer_preserves_memberships_and_later_revocations(dbadmin_db, history, delta):
    db = dbadmin_db
    team = AgentGroup(name="Existing group")
    title = Title(label="Mx", gender="M")
    manager = UserModel(email="team-upgrade@example.test", hashed_password="unused", is_active=True)
    db.add_all([team, title, manager])
    await db.flush()
    agent = Agent(code="legacy-team", first_name="Legacy", last_name="Agent", title_id=title.id, user_id=manager.id)
    db.add(agent)
    await db.flush()
    await db.execute(text("ALTER TABLE agents ADD COLUMN group_id integer REFERENCES agent_groups(id)"))
    await db.execute(text("UPDATE agents SET group_id = :team WHERE id = :agent"), {"team": team.id, "agent": agent.id})
    if history == "absent":
        await db.execute(text("DELETE FROM dbadmin_actions WHERE key='app.agent.team_memberships'"))
    elif history == "legacy_pending":
        await db.execute(text("""
            UPDATE dbadmin_actions SET status='failed', finished_at=NULL,
                checksum='preserve-group-identities-and-agent-memberships'
            WHERE key='app.agent.team_memberships'
        """))
    await db.commit()
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    await stage_actions(registry, delta)
    assert not await validate_open_actions(registry)
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert not issues and results[0].status is DbAdminActionStatus.APPLIED
    rows = (await db.scalars(select(AgentTeam).where(AgentTeam.agent_id == agent.id))).all()
    if history == "completed":
        # A published import already completed, followed by a legitimate removal
        # while another action kept the legacy column alive.
        assert rows == []
    else:
        assert len(rows) == 1 and rows[0].team_id == team.id
        await db.delete(rows[0])
        await db.commit()
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, delta)
    assert not issues and results[0].status is DbAdminActionStatus.ALREADY_SATISFIED
    assert list(await db.scalars(select(AgentTeam).where(AgentTeam.agent_id == agent.id))) == []
    await db.execute(text("UPDATE galaris_migration.agent_team_sources SET team=team+1000, transferred=false WHERE identity=:id"),
                     {"id": agent.id})
    await db.commit()
    await stage_actions(registry, delta)
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert results[0].status is DbAdminActionStatus.FAILED
    assert len(issues) == 1 and issues[0].fatal and "source changed" in issues[0].message
    assert list(await db.scalars(select(AgentTeam).where(AgentTeam.agent_id == agent.id))) == []


@pytest.mark.asyncio
async def test_native_manager_backfill_keeps_creators_and_falls_back_to_an_active_user(dbadmin_db):
    db = dbadmin_db
    creator = UserModel(email="legacy-creator@example.test", hashed_password="unused", is_active=False)
    fallback = UserModel(email="active-manager@example.test", hashed_password="unused", is_active=True)
    title = Title(label="Synthetic manager", gender="M")
    db.add_all([creator, fallback, title])
    await db.flush()
    for code, created_by in (("has-creator", creator.id), ("no-creator", None)):
        db.add(Agent(code=code, first_name="Synthetic", last_name="Manager", user_id=fallback.id,
                     created_by=created_by, title_id=title.id))
    await db.flush()
    await db.execute(text("ALTER TABLE public.agents ALTER COLUMN user_id DROP NOT NULL"))
    await db.execute(text("UPDATE public.agents SET user_id = NULL WHERE code IN ('has-creator', 'no-creator')"))
    await db.commit()
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    await stage_actions(registry, SchemaTransitionSet())
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert not results and not issues
    delta = SchemaTransitionSet(required_columns=(RequiredColumnTransition("agents", "user_id"),))
    await stage_actions(registry, delta)
    with pytest.raises(NativePostgresError, match="cannot run in phase"):
        await run_postgres_command("/usr/local/bin/galaris-runtime", "dbadmin-run-native-action", {
            "key": "app.agent.backfill_human_managers", "phase": "before_expand",
            "delta": {"required_columns": ["agents.user_id"]},
        }, timeout=5)
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert not issues and results[0].status is DbAdminActionStatus.APPLIED
    managers = dict((await db.execute(text("""
        SELECT code, user_id FROM public.agents WHERE code IN ('has-creator', 'no-creator')
    """))).tuples().all())
    expected_fallback = await db.scalar(text("SELECT id FROM public.users WHERE is_active ORDER BY id LIMIT 1"))
    assert managers == {"has-creator": creator.id, "no-creator": expected_fallback}


@pytest.mark.asyncio
async def test_native_agent_action_rolls_back_its_changes_if_the_receipt_cannot_commit(dbadmin_db):
    db = dbadmin_db
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    delta = SchemaTransitionSet(added_tables=frozenset({"titles"}))
    await db.execute(delete(Title))
    await db.commit()
    await stage_actions(registry, delta)
    await db.execute(text("""
        ALTER TABLE public.dbadmin_actions ADD CONSTRAINT synthetic_block_action_receipt
        CHECK (key <> 'app.agent.initial_titles' OR status <> 'applied')
    """))
    await db.commit()

    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert results[0].status is DbAdminActionStatus.FAILED
    assert issues[0].fatal and "synthetic_block_action_receipt" in issues[0].message
    assert list(await db.scalars(select(Title))) == []
    assert await db.scalar(text("SELECT status FROM public.dbadmin_actions WHERE key = 'app.agent.initial_titles'")) == "deferred"
    await db.execute(text("ALTER TABLE public.dbadmin_actions DROP CONSTRAINT synthetic_block_action_receipt"))
    await db.commit()

    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert not issues and results[0].status is DbAdminActionStatus.APPLIED
    assert len((await db.scalars(select(Title))).all()) == 2
