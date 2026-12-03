"""Expand current documentary sharing rules into individual beneficiaries."""

from collections.abc import Collection
from pathlib import Path
from typing import Literal
from uuid import UUID

from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.sql.elements import TextClause

from core.database import get_db, lock_resource_sharing
from core.team import TeamMember


_SYNC_TEMPLATE = Path(__file__).with_suffix('.sql').read_text(encoding='utf-8')


_DOCUMENT_POLICIES = """
        SELECT id FROM share_configs
        WHERE resource_kind = 'document'
          AND (CAST(:share_ids AS uuid[]) IS NULL OR id = ANY(CAST(:share_ids AS uuid[])))
"""
_TEAM_POLICIES = """
        SELECT d.share_id AS id FROM share_grants g JOIN documents d ON d.share_id = g.share_id
        WHERE g.team_id = :team_id
        UNION
        SELECT d.share_id FROM documents d JOIN share_configs c ON c.id = d.share_id
        WHERE c.group_access > 0 AND (
            d.owner_agent_id IN (SELECT agent_id FROM agent_teams WHERE team_id = :team_id)
            OR d.owner_user_id IN (SELECT user_id FROM team_users WHERE team_id = :team_id)
        )
"""
_USER_POLICIES = Path(__file__).with_name("effective_sharing_user_policies.sql").read_text(
    encoding="utf-8",
)


def _sync_statement(policies: str, *, beneficiary: Literal["agent_id", "user_id"] | None = None) -> TextClause:
    # Both fragments come exclusively from the fixed statements below. The
    # caller binds identities. Filter source AND target for a member update.
    source_scope = f"c.{beneficiary} = :member_id" if beneficiary else "true"
    target_scope = f"e.{beneficiary} = :member_id" if beneficiary else "true"
    return text(_SYNC_TEMPLATE.format(policies=policies, source_scope=source_scope, target_scope=target_scope))


_SYNC = _sync_statement(_DOCUMENT_POLICIES)
_ARCHIVE_TEAM = _sync_statement(_TEAM_POLICIES)
_ACTIVATE_USER = _sync_statement(_USER_POLICIES, beneficiary="user_id")
_MEMBER_SYNC = {
    "agent": _sync_statement(_TEAM_POLICIES, beneficiary="agent_id"),
    "user": _sync_statement(_TEAM_POLICIES, beneficiary="user_id"),
}


async def project_document_access(session: AsyncSession, share_ids: Collection[UUID] | None = None) -> None:
    """Repair the documentary projection within the caller's sharing transaction."""
    if share_ids is not None and not share_ids:
        return
    if share_ids is None:
        # Serialize a full maintenance rebuild with live ACL edits.
        await lock_resource_sharing(session)
    await session.flush()
    await session.execute(_SYNC, {"share_ids": list(share_ids) if share_ids is not None else None})


async def project_team_access(session: AsyncSession, team_id: int, member: TeamMember | None) -> None:
    """Apply the effective delta for policies referencing the changed team."""
    await session.flush()
    if member is None:
        await session.execute(_ARCHIVE_TEAM, {"team_id": team_id})
        return
    kind, identity = member
    await session.execute(_MEMBER_SYNC[kind], {"team_id": team_id, "member_id": identity})


async def project_user_document_access(user_id: int, active: bool) -> None:
    """Synchronize just this account using its freshly persisted eligibility."""
    db = get_db()
    if active:
        await db.execute(_ACTIVATE_USER, {"member_id": user_id})
    else:
        await db.execute(text("""
            DELETE FROM share_effective_access e USING share_configs c
            WHERE e.user_id = :member_id AND e.share_id = c.id AND c.resource_kind = 'document'
        """), {"member_id": user_id})


async def initialize_agent_document_access(agent_id: int) -> None:
    """A new identity can already have team or owner rows from its initializers."""
    await get_db().execute(text("""
        INSERT INTO share_effective_access AS e (share_id, agent_id, can_write)
        SELECT d.share_id, :agent_id, c.global_access = 2
        FROM documents d JOIN share_configs c ON c.id = d.share_id
        WHERE d.deleted_at IS NULL AND c.deleted_at IS NULL AND c.global_access > 0
        ON CONFLICT (agent_id, share_id) DO UPDATE SET can_write = true
        WHERE excluded.can_write AND NOT e.can_write
    """), {"agent_id": agent_id})
