"""Rebuild committed sharing projections without widening Document permissions."""

import asyncio
from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.agent import Agent, AgentTeamModel
from app.agent.models import Title
from app.document import Document
from app.share import ShareConfig, ShareEffectiveAccess, ShareGrant
from core.database import get_db_session, lock_resource_sharing, run_postgres_command
from core.native_runtime import RuntimeFeature, runtime_binary
from core.team import TeamModel, TeamUserModel
from core.user import UserModel


def human(label, *, active=True):
    return UserModel(email=f"{label}-{uuid4().hex}@example.test", hashed_password="unused", is_active=active)


def document(label, *, agent=None, user=None, global_access=0, group_access=0):
    return Document(title=label, owner_agent_id=agent, owner_user_id=user, provider_code="native",
                    resource_id=str(uuid4()), content="<p>Synthetic</p>", content_hash="0" * 64,
                    share=ShareConfig(id=uuid4(), resource_kind="document", global_access=global_access,
                                      group_access=group_access))


async def reconcile():
    binary = runtime_binary(RuntimeFeature.DOCUMENT_EFFECTIVE_ACCESS)
    assert binary is not None
    await run_postgres_command(binary, "document-reconcile-effective-access", {})


@pytest.mark.asyncio
async def test_repair_keeps_only_live_beneficiaries_and_preserves_unrelated_policies(committed_database):
    async with get_db_session() as db:
        manager, member, outsider, inactive = (
            human("owner"), human("team-member"), human("outsider"), human("inactive", active=False),
        )
        title = Title(label="Synthetic document access", gender="X")
        agents = [Agent(code=f"document-access-{index}", first_name="Synthetic", last_name=str(index),
                        title=title, user=manager, agent_driver="internal") for index in range(4)]
        live_team = TeamModel(name="Synthetic live team")
        dead_team = TeamModel(name="Synthetic deleted team")
        dead_team.soft_delete()
        db.add_all([manager, member, outsider, inactive, title, *agents, live_team, dead_team])
        await db.flush()
        owner_agent, peer, denied, archived = (agent.id for agent in agents)
        agents[3].soft_delete()
        owner_user, member_user, outsider_user, inactive_user = (user.id for user in
                                                               (manager, member, outsider, inactive))
        db.add_all(AgentTeamModel(team_id=live_team.id, agent_id=agent_id)
                   for agent_id in (owner_agent, peer, archived))
        db.add(AgentTeamModel(team_id=dead_team.id, agent_id=denied))
        db.add_all(TeamUserModel(team_id=live_team.id, user_id=user_id) for user_id in (member_user, inactive_user))
        team_doc = document("Team", agent=owner_agent, group_access=1)
        global_doc = document("Global", user=owner_user, global_access=1)
        deleted_doc = document("Deleted document", user=owner_user, global_access=2)
        deleted_doc.soft_delete()
        dead_policy_doc = document("Deleted policy", user=owner_user, global_access=2)
        dead_policy_doc.share.soft_delete()
        orphan = ShareConfig(id=uuid4(), resource_kind="document", global_access=2, group_access=0)
        process = ShareConfig(id=uuid4(), resource_kind="process", global_access=0, group_access=0)
        db.add_all([team_doc, global_doc, deleted_doc, dead_policy_doc, orphan, process])
        await db.flush()
        team_id, global_id, deleted_id, dead_policy_id = (item.share_id for item in
                                                        (team_doc, global_doc, deleted_doc, dead_policy_doc))
        orphan_id, process_id = orphan.id, process.id
        db.add_all([
            ShareGrant(share_id=team_id, team_id=live_team.id, can_write=True),
            ShareGrant(share_id=team_id, team_id=dead_team.id, can_write=True),
            ShareGrant(share_id=team_id, user_id=outsider_user, can_write=False),
            ShareGrant(share_id=team_id, user_id=inactive_user, can_write=True),
            ShareEffectiveAccess(share_id=team_id, user_id=outsider_user, can_write=True),
            ShareEffectiveAccess(share_id=team_id, agent_id=denied, can_write=True),
            ShareEffectiveAccess(share_id=global_id, user_id=inactive_user, can_write=True),
            ShareEffectiveAccess(share_id=deleted_id, agent_id=peer, can_write=True),
            ShareEffectiveAccess(share_id=dead_policy_id, user_id=member_user, can_write=True),
            ShareEffectiveAccess(share_id=orphan_id, user_id=member_user, can_write=True),
        ])
        unrelated = ShareEffectiveAccess(share_id=process_id, user_id=outsider_user, can_write=True)
        db.add(unrelated)
        await db.flush()
        unrelated_id = unrelated.id

    selected = (team_id, global_id, deleted_id, dead_policy_id, orphan_id, process_id)
    test_agents = (owner_agent, peer, denied, archived)
    test_users = (owner_user, member_user, outsider_user, inactive_user)
    expected = {
        (team_id, owner_agent, None): True,
        (team_id, peer, None): True,
        (team_id, None, member_user): True,
        (team_id, None, outsider_user): False,
        (global_id, owner_agent, None): False,
        (global_id, peer, None): False,
        (global_id, denied, None): False,
        (global_id, None, owner_user): True,
        (global_id, None, outsider_user): False,
        (global_id, None, member_user): False,
        (process_id, None, outsider_user): True,
    }

    last_rows = None
    for _ in range(2):
        await reconcile()
        async with get_db_session() as db:
            rows = list(await db.scalars(select(ShareEffectiveAccess).where(
                ShareEffectiveAccess.share_id.in_(selected),
                ShareEffectiveAccess.agent_id.in_(test_agents) | ShareEffectiveAccess.user_id.in_(test_users),
            )))
            assert {(row.share_id, row.agent_id, row.user_id): row.can_write for row in rows} == expected
            assert next(row.id for row in rows if row.share_id == process_id) == unrelated_id
            snapshot = sorted(row.id for row in rows)
            if last_rows is not None:
                assert snapshot == last_rows
            last_rows = snapshot
            assert len(list(await db.scalars(select(ShareGrant).where(ShareGrant.share_id == team_id)))) == 4


@pytest.mark.asyncio
async def test_repair_waits_for_live_sharing_transaction_and_projects_new_committed_grant(committed_database):
    async with get_db_session() as db:
        owner, reader = human("owner"), human("reader")
        db.add_all([owner, reader])
        await db.flush()
        item = document("Synthetic lock", user=owner.id)
        db.add(item)
        await db.flush()
        share_id, reader_id = item.share_id, reader.id

    action = None
    try:
        async with get_db_session() as writer:
            await lock_resource_sharing(writer)
            writer.add(ShareGrant(share_id=share_id, user_id=reader_id, can_write=True))
            await writer.flush()
            action = asyncio.create_task(reconcile())
            async with committed_database() as observer, asyncio.timeout(5):
                while not await observer.scalar(text("""
                    SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database()
                    AND application_name='galaris-document-access-reconciler' AND wait_event_type='Lock')
                """)):
                    assert not action.done()
                    await observer.rollback()
                    await asyncio.sleep(0.01)
        await asyncio.wait_for(action, 5)
    finally:
        if action and not action.done():
            action.cancel()
            await asyncio.gather(action, return_exceptions=True)

    async with get_db_session() as db:
        assert await db.scalar(select(ShareEffectiveAccess.can_write).where(
            ShareEffectiveAccess.share_id == share_id, ShareEffectiveAccess.user_id == reader_id,
        )) is True
