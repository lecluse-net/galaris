"""Opaque server-issued authority for a concrete managed runtime run.

A reusable agent token identifies a principal. It never selects an active Work or run.
The orchestrator issues the extra credential and owns its lifetime and replacement.
"""

from datetime import datetime, timedelta, timezone
import hashlib
from uuid import UUID
from collections.abc import Awaitable, Callable, Sequence
from typing import Any

from sqlalchemy import select, update

from app.agent import AgentRunRequest, ResolvedExecutionTarget, get_agent_record, configured_harness_selection
from core.database import get_db_session
from core.util import get_encryption_service

from .authorization import fingerprint, authorization_context_snapshot
from .authorization_models import ActionAuthorization, RuntimeRunGrant
from .contracts import ToolCallRejectedError
from .runtime_principals import RuntimePrincipal, runtime_principal_port

_runtime_configurations: dict[str, Callable[[int], Awaitable[dict[str, Any]]]] = {}
_runtime_dispatch_guards: dict[str, Callable[[int, str, UUID | None, datetime | None], Awaitable[bool]]] = {}
_runtime_authorization_waiters: dict[str, Callable[[int, str, UUID, str], Awaitable[bool]]] = {}


def register_runtime_authorization_waiter(prefix: str, callback: Callable[[int, str, UUID, str], Awaitable[bool]]) -> None:
    """Let an owning domain prove a durable wait on its separate approval context."""
    _runtime_authorization_waiters[prefix] = callback


async def runtime_authorization_visible(grant: RuntimeRunGrant, row: ActionAuthorization) -> bool:
    if row.agent_id != grant.agent_id:
        return False
    if row.runtime_grant_id == grant.id and row.context_key == grant.context_key:
        return True
    # A domain approval can have several waiters, but never lends another run's authority.
    if row.runtime_grant_ref is not None or row.runtime_grant_id is not None or row.source != "mcp":
        return False
    callback = _runtime_authorization_waiters.get(row.context_key.split(":", 1)[0])
    return bool(callback and await callback(grant.agent_id, row.context_key, row.id, grant.context_key))


def register_runtime_dispatch_guard(prefix: str, callback: Callable[[int, str, UUID | None, datetime | None], Awaitable[bool]]) -> None:
    _runtime_dispatch_guards[prefix] = callback


async def runtime_dispatch_ready(grant: RuntimeRunGrant, *, decided_at: datetime | None = None) -> bool:
    """Human consent cannot release a managed actor before its owner has resumed."""
    prefix = grant.context_key.split(":", 1)[0]
    callback = _runtime_dispatch_guards.get(prefix)
    if callback is None:
        return prefix != "work"
    return await callback(grant.agent_id, grant.context_key, grant.attempt_key, decided_at)


async def runtime_action_status(grant: RuntimeRunGrant, row: ActionAuthorization) -> str:
    domain_wait = row.runtime_grant_id != grant.id
    decided_at = ((row.decided_at or row.created_at) if domain_wait else
                  row.finished_at or (row.decided_at if row.decision_source == "human" else None))
    if (domain_wait or row.status in ("approved", "denied", "expired", "invalidated")) and not await runtime_dispatch_ready(grant,
            decided_at=decided_at):
        # Consent remains durable until the owner can admit the exact callback.
        return "pending"
    return row.status


async def runtime_authorizations_ready(credential: str, *, agent_id: int, identifiers: Sequence[UUID]) -> bool:
    """Keep the owner's lease while an actor catches up with usable decisions.

    A fast answer during the old attempt still requires suspension and a new
    claim. Use the same readiness rule as runtime polling, not durable status alone.
    """
    if not identifiers:
        return False
    async with get_db_session() as db:
        grant = await db.scalar(select(RuntimeRunGrant).where(
            RuntimeRunGrant.credential_hash == fingerprint(credential), RuntimeRunGrant.agent_id == agent_id,
            RuntimeRunGrant.active.is_(True), RuntimeRunGrant.unexpired_at(datetime.now(timezone.utc))))
        if grant is None:
            return False
        rows = list(await db.scalars(select(ActionAuthorization).where(
            ActionAuthorization.id.in_(identifiers), ActionAuthorization.agent_id == agent_id)))
        if len(rows) != len(set(identifiers)):
            return False
        if not all([await runtime_authorization_visible(grant, row) for row in rows]):
            return False
        return all([await runtime_action_status(grant, row) != "pending" for row in rows])


def register_runtime_authorization_configuration(runtime: str, callback: Callable[[int], Awaitable[dict[str, Any]]]) -> None:
    _runtime_configurations[runtime] = callback


async def runtime_authorization_configuration(agent_id: int, runtime: str) -> dict[str, Any]:
    callback = _runtime_configurations.get(runtime)
    return await callback(agent_id) if callback else {}


async def runtime_grant_snapshot(agent_id: int, runtime: str, context: str) -> dict[str, Any]:
    return {"context": await authorization_context_snapshot(agent_id, context),
        "configuration": await runtime_authorization_configuration(agent_id, runtime)}


def _run_context(request: AgentRunRequest) -> str:
    if request.work_id:
        return f"work:{request.work_id}"
    round_key = request.messaging_context.get("round_id") or request.work_data.get("conversation_round_id")
    if round_key:
        session = request.messaging_context.get("voice_session_id") or request.work_data.get("voice_session_id")
        return f"voice:{session}:round:{round_key}" if session else f"round:{round_key}"
    return f"principal:runtime:{request.run_id}"


async def issue_runtime_run_grant(request: AgentRunRequest) -> str:
    if request.target is None:
        raise PermissionError("A frozen external Harness target is required")
    return await _issue_runtime_grant(
        request.agent_id, request.target, _run_context(request), request.run_id, request.attempt_id,
        None if request.work_id is not None else timedelta(hours=24),
    )


async def issue_deep_runtime_grant(
    agent_id: int, target: ResolvedExecutionTarget, session_id: UUID, submission_id: UUID,
) -> str:
    """Keep control and consent tied to one input, not a resumable native session."""
    return await _issue_runtime_grant(
        agent_id, target, f"deep:{session_id}:submission:{submission_id}", submission_id, None, timedelta(days=7),
    )


async def _issue_runtime_grant(
    agent_id: int, target: ResolvedExecutionTarget, context: str, run_id: UUID,
    attempt_id: UUID | None, lifetime: timedelta | None,
) -> str:
    if not target.target_ref.startswith("harness:"):
        raise PermissionError("A frozen external Harness target is required")
    async with get_db_session() as db:
        from app.agent import authorization_policy
        await authorization_policy(agent_id, lock=True)
        agent = await get_agent_record(agent_id)
        selected = await configured_harness_selection(agent) if agent else None
        if selected is None or selected.status != "ready" or selected.metadata.get("authorization_enabled") is not True or target.target_ref != f"harness:{selected.id}" or target.revision != str(selected.revision):
            raise PermissionError("The frozen runtime assignment changed")
        token = await runtime_principal_port().for_agent(agent_id)
        if token is None or not token.enabled:
            raise PermissionError("An external runtime principal is required")
        await db.execute(update(RuntimeRunGrant).where(RuntimeRunGrant.agent_id == agent_id,
            RuntimeRunGrant.context_key == context, RuntimeRunGrant.active.is_(True)).values(active=False))
        from uuid import uuid4
        identifier = uuid4()
        expires = datetime.now(timezone.utc) + lifetime if lifetime is not None else None
        credential = get_encryption_service().encrypt(f"runtime-run:{identifier}:{uuid4()}")
        db.add(RuntimeRunGrant(id=identifier, agent_id=agent_id, token_id=token.id,
            credential_hash=fingerprint(credential), actor_key=hashlib.sha256(credential.encode()).hexdigest(),
            context_fingerprint=fingerprint(await runtime_grant_snapshot(agent_id, target.provider_code, context)), runtime=target.provider_code,
            context_key=context, run_key=run_id, attempt_key=attempt_id,
            target_ref=target.target_ref, target_revision=target.revision,
            expires_at=expires))
        await db.commit()
    return credential


async def resolve_runtime_run_grant(credential: str, *, principal: RuntimePrincipal) -> RuntimeRunGrant:
    if not principal.enabled:
        raise PermissionError("The runtime principal is disabled")
    async with get_db_session() as db:
        row = await db.scalar(select(RuntimeRunGrant).where(
            RuntimeRunGrant.credential_hash == fingerprint(credential), RuntimeRunGrant.token_id == principal.id,
            RuntimeRunGrant.agent_id == principal.agent_id, RuntimeRunGrant.active.is_(True),
            RuntimeRunGrant.unexpired_at(datetime.now(timezone.utc))))
        if row is None:
            raise PermissionError("Invalid, stale or foreign runtime run context")
        agent = await get_agent_record(row.agent_id)
        target = await configured_harness_selection(agent) if agent is not None else None
        if target is None or target.status != "ready" or target.metadata.get("authorization_enabled") is not True or row.target_ref != f"harness:{target.id}" or row.target_revision != str(target.revision):
            raise PermissionError("The runtime assignment changed")
        try:
            snapshot = await runtime_grant_snapshot(row.agent_id, row.runtime, row.context_key)
        except ToolCallRejectedError as exc:
            raise PermissionError("The runtime objective or context changed") from exc
        if row.context_fingerprint != fingerprint(snapshot):
            raise PermissionError("The runtime objective or context changed")
        return row


async def revoke_runtime_run_grant(run_id: UUID) -> RuntimeRunGrant | None:
    """Revoke before asking the runtime to stop; a lost reply cannot authorize more effects."""
    from .authorization_models import ActionAuthorization
    async with get_db_session() as db:
        row = await db.scalar(select(RuntimeRunGrant).where(RuntimeRunGrant.run_key == run_id).with_for_update())
        if row is None:
            return None
        row.active = False
        now = datetime.now(timezone.utc)
        await db.execute(update(ActionAuthorization).where(ActionAuthorization.runtime_grant_id == row.id,
            ActionAuthorization.status.in_(("pending", "approved"))).values(status="invalidated",
                encrypted_arguments=None, notification_due_at=None, wake_due_at=now, finished_at=now))
        await db.commit()
        return row


async def close_runtime_run_grant(credential: str) -> None:
    async with get_db_session() as db:
        await db.execute(update(RuntimeRunGrant).where(RuntimeRunGrant.credential_hash == fingerprint(credential)).values(active=False))
        await db.commit()


async def renew_runtime_run_grant(credential: str, request: AgentRunRequest) -> str:
    """Transfer a suspended runtime to the new orchestrator attempt, without widening it."""
    async with get_db_session() as db:
        from app.agent import authorization_policy
        await authorization_policy(request.agent_id, lock=True)
        row = await db.scalar(select(RuntimeRunGrant).where(RuntimeRunGrant.credential_hash == fingerprint(credential),
            RuntimeRunGrant.agent_id == request.agent_id).with_for_update())
        if row is None:
            raise PermissionError("The suspended runtime authority is missing; the existing run cannot be resumed")
        if not row.active:
            raise PermissionError("The suspended runtime authority was revoked")
        if row.has_expired(datetime.now(timezone.utc)):
            raise PermissionError("The suspended runtime authority expired")
        if request.target is None:
            raise PermissionError("The suspended runtime has no frozen target")
        if row.target_ref != request.target.target_ref or row.target_revision != request.target.revision:
            raise PermissionError("The suspended runtime target changed")
        principal = await runtime_principal_port().by_key(row.token_id)
        agent = await get_agent_record(row.agent_id)
        selected = await configured_harness_selection(agent) if agent else None
        if principal is None or not principal.enabled or selected is None or selected.status != "ready" or selected.metadata.get("authorization_enabled") is not True or row.target_ref != f"harness:{selected.id}" or row.target_revision != str(selected.revision):
            raise PermissionError("The suspended runtime assignment was revoked")
        expected_context = _run_context(request)
        if expected_context.startswith("principal:runtime:") and request.resume_checkpoint is not None and request.resume_checkpoint.runtime_run_id == row.actor_key:
            expected_context = row.context_key
        if row.context_key != expected_context or row.context_fingerprint != fingerprint(await runtime_grant_snapshot(row.agent_id, row.runtime, row.context_key)):
            raise PermissionError("The suspended runtime context changed")
        row.run_key, row.attempt_key = request.run_id, request.attempt_id
        await db.commit()
    return credential
