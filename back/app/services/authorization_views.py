"""Read contracts for domain journals displaying the common action decision."""

from collections.abc import Collection
from dataclasses import dataclass
from datetime import datetime, timezone
from uuid import UUID

from sqlalchemy import Select, select
from sqlalchemy.orm import load_only

from core.database import get_db

from .authorization_models import ActionAuthorization


@dataclass(frozen=True)
class AuthorizationReview:
    id: UUID
    agent_id: int
    connection_id: int | None
    approver_user_id: int
    status: str
    decided_at: datetime | None
    decision_source: str | None
    created_at: datetime


def pending_authorization_ids() -> Select[tuple[UUID]]:
    """Composable filter for journals; transport state remains domain-owned."""
    return select(ActionAuthorization.id).where(
        ActionAuthorization.status == "pending",
        ActionAuthorization.unexpired_at(datetime.now(timezone.utc)),
    )


def _review(row: ActionAuthorization) -> AuthorizationReview:
    status = row.status
    if status in ("pending", "approved") and row.has_expired(datetime.now(timezone.utc)):
        status = "expired"
    return AuthorizationReview(
        row.id, row.agent_id, row.connection_id, row.approver_user_id,
        status, row.decided_at, row.decision_source, row.created_at,
    )


async def authorization_reviews(
    identifiers: Collection[UUID],
) -> dict[UUID, AuthorizationReview]:
    if len(identifiers) > 500:
        raise ValueError("Read at most 500 authorization decisions")
    if not identifiers:
        return {}
    rows = await get_db().scalars(
        select(ActionAuthorization)
        .where(ActionAuthorization.id.in_(identifiers))
        .options(load_only(
            ActionAuthorization.id, ActionAuthorization.agent_id, ActionAuthorization.connection_id,
            ActionAuthorization.approver_user_id, ActionAuthorization.status, ActionAuthorization.expires_at,
            ActionAuthorization.decided_at, ActionAuthorization.decision_source, ActionAuthorization.created_at,
        ))
        .execution_options(populate_existing=True)
    )
    return {row.id: _review(row) for row in rows}
