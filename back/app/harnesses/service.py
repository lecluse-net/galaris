"""External Harness catalogue and embedded or external driver selection."""

from __future__ import annotations

import asyncio
from contextlib import AsyncExitStack
from collections.abc import Collection, Mapping
from typing import Any, cast
from uuid import UUID

from sqlalchemy import func, select
from sqlalchemy.exc import IntegrityError

from app.agent import (
    Agent, AgentDriverSpec, agent_has_open_work_items, driver_capabilities, get_agent_record,
    list_driver_specs, list_driver_statuses, normalize_capabilities,
)
from core.database import get_db
from core.util import get_encryption_service

from .contracts import (
    HarnessCapability,
    HarnessCredentials,
    HarnessLifecycleStatus,
    HarnessTarget,
)
from .models import AgentHarness, Harness
from .openai_provider import provider
from .schemas import (
    HarnessCatalogCreate,
    HarnessCatalogRead,
    HarnessCatalogUpdate,
    HarnessProbe,
    HarnessProbeResult,
    HarnessRead,
    HarnessSelectionUpdate,
)


class HarnessConflictError(RuntimeError):
    """A Harness operation would violate selection or lifecycle invariants."""


_agent_locks: dict[int, asyncio.Lock] = {}


def agent_lock(agent_id: int) -> asyncio.Lock:
    return _agent_locks.setdefault(agent_id, asyncio.Lock())


async def _assignment_for_agent(agent_id: int) -> AgentHarness | None:
    return await get_db().scalar(
        select(AgentHarness).where(AgentHarness.agent_id == agent_id)
    )


async def _catalogue_harness(harness_id: UUID) -> Harness | None:
    return await get_db().get(Harness, harness_id)


async def _catalogue_choice(harness_id: UUID) -> Harness | None:
    row = await _catalogue_harness(harness_id)
    return row if row is not None and row.provider_code == provider.code else None


async def _harness_for_assignment(assignment: AgentHarness) -> Harness | None:
    if assignment.provider_code != provider.code or assignment.harness_id is None:
        return None
    return await _catalogue_choice(assignment.harness_id)


async def _assignments_for(
    harness: Harness,
    *,
    agent_ids: Collection[int] | None = None,
) -> list[AgentHarness]:
    query = select(AgentHarness).where(AgentHarness.harness_id == harness.id)
    if agent_ids is not None:
        query = query.where(AgentHarness.agent_id.in_(agent_ids))
    return list((await get_db().scalars(query.order_by(AgentHarness.agent_id))).all())


async def _assignment_counts(
    harnesses: Collection[Harness],
    *,
    agent_ids: Collection[int] | None = None,
) -> dict[UUID, int]:
    """Count visible selections in SQL without materializing runtime payloads."""
    if not harnesses or (agent_ids is not None and not agent_ids):
        return {}
    query = select(AgentHarness.harness_id, func.count()).where(
        AgentHarness.harness_id.in_([row.id for row in harnesses]),
    )
    if agent_ids is not None:
        query = query.where(AgentHarness.agent_id.in_(agent_ids))
    rows = await get_db().execute(query.group_by(AgentHarness.harness_id))
    return {harness_id: count for harness_id, count in rows if harness_id is not None}


def _decrypt(value: str | None) -> str | None:
    if not value:
        return None
    encryption = get_encryption_service()
    return encryption.decrypt(value) if encryption.is_encrypted(value) else value


def _encrypt(value: str | None) -> str | None:
    if not value:
        return None
    encryption = get_encryption_service()
    return value if encryption.is_encrypted(value) else encryption.encrypt(value)


def _capabilities(
    assignment: AgentHarness,
    harness: Harness,
) -> frozenset[HarnessCapability]:
    stored = normalize_capabilities(assignment.capabilities or harness.capabilities)
    return provider.capabilities() & stored


def _catalogue_read(harness: Harness, *, assigned_agents: int) -> HarnessCatalogRead:
    return HarnessCatalogRead(
        id=harness.id,
        name=harness.name,
        provider_code=harness.provider_code,
        provider_label=provider.label,
        driver_code=harness.driver_code,
        enabled=harness.enabled,
        base_url=harness.base_url,
        model=harness.model,
        token_configured=bool(harness.api_token_encrypted),
        settings=dict(harness.settings or {}),
        revision=int(harness.revision or 1),
        capabilities=sorted(normalize_capabilities(provider.capabilities())),
        containerized=provider.containerized,
        max_parallel_work_items=provider.max_parallel_work_items,
        assigned_agents=assigned_agents,
        last_error=harness.last_error,
    )


def _selection_read(
    assignment: AgentHarness,
    harness: Harness,
) -> HarnessRead:
    return HarnessRead(
        id=assignment.id,
        harness_id=harness.id,
        agent_id=assignment.agent_id,
        internal=False,
        name=harness.name,
        provider_code=harness.provider_code,
        driver_code=harness.driver_code,
        base_url=assignment.runtime_base_url or harness.base_url,
        model=assignment.runtime_model or harness.model,
        token_configured=bool(
            assignment.runtime_token_encrypted or harness.api_token_encrypted
        ),
        lifecycle_status=cast(HarnessLifecycleStatus, assignment.lifecycle_status),
        revision=assignment.revision,
        capabilities=sorted(_capabilities(assignment, harness)),
        containerized=provider.containerized,
        max_parallel_work_items=provider.max_parallel_work_items,
        last_error=assignment.last_error,
    )


def embedded_driver_specs() -> dict[str, AgentDriverSpec]:
    return {spec.code: spec for spec in list_driver_specs() if spec.transport == "embedded"}


def internal_read(agent_id: int, driver_code: str = "internal") -> HarnessRead:
    spec = embedded_driver_specs().get(driver_code)
    if spec is None:
        raise ValueError(f"Unknown embedded Harness: {driver_code!r}.")
    status = next(status for status in list_driver_statuses() if status.code == spec.code)
    # Keep the historical Pydantic selection representation for existing clients.
    capabilities: list[HarnessCapability] = (
        ["execute", "streaming", "skills", "runtime_files", "mcp", "memory"]
        if driver_code == "internal" else sorted(driver_capabilities(spec))
    )
    return HarnessRead(
        agent_id=agent_id,
        internal=True,
        name="Pydantic AI" if driver_code == "internal" else spec.label_key,
        provider_code=spec.code,
        driver_code=spec.code,
        lifecycle_status="ready" if status.available else "error",
        capabilities=capabilities if status.available else [],
        containerized=False,
        max_parallel_work_items=spec.max_parallel_work_items,
        last_error=status.reason,
    )


async def list_catalogue(
    *,
    enabled_only: bool = False,
    agent_ids: Collection[int] | None = None,
) -> list[HarnessCatalogRead]:
    openai_rows = list(
        (
            await get_db().scalars(
                select(Harness)
                .where(Harness.provider_code == "openai_messages")
                .order_by(Harness.name)
            )
        ).all()
    )
    rows = sorted(
        [row for row in openai_rows if not enabled_only or row.enabled],
        key=lambda item: item.name.lower(),
    )
    counts = await _assignment_counts(rows, agent_ids=agent_ids)
    return [_catalogue_read(row, assigned_agents=counts.get(row.id, 0)) for row in rows]


async def get_catalogue_harness(
    harness_id: UUID,
    *,
    agent_ids: Collection[int] | None = None,
) -> HarnessCatalogRead:
    row = await _catalogue_choice(harness_id)
    if row is None:
        raise LookupError("Harness not found.")
    counts = await _assignment_counts([row], agent_ids=agent_ids)
    return _catalogue_read(row, assigned_agents=counts.get(row.id, 0))


async def _validated_catalogue_values(
    *,
    base_url: str | None,
    token: str | None,
    model: str | None,
) -> tuple[str | None, str | None]:
    from .openai_provider import validate_configuration

    result = await validate_configuration(
        base_url=base_url,
        token=token,
        model=model,
    )
    return result.base_url, result.model


async def _require_unique_name(name: str, *, excluding: UUID | None = None) -> None:
    query = select(Harness.id).where(func.lower(Harness.name) == name.lower())
    if excluding is not None:
        query = query.where(Harness.id != excluding)
    if await get_db().scalar(query) is not None:
        raise HarnessConflictError("A Harness with this name already exists.")


async def create_catalogue_harness(data: HarnessCatalogCreate) -> HarnessCatalogRead:
    if data.provider_code != "openai_messages":
        raise HarnessConflictError(
            "Only OpenAI Messages Harnesses can be added to the catalogue."
        )
    await _require_unique_name(data.name)
    base_url, model = await _validated_catalogue_values(
        base_url=data.base_url,
        token=data.token,
        model=data.model,
    )
    row = Harness(
        name=data.name,
        provider_code=provider.code,
        driver_code=provider.driver_code,
        enabled=data.enabled,
        base_url=base_url,
        model=model,
        api_token_encrypted=_encrypt(data.token),
        settings=dict(data.settings),
        capabilities=sorted(normalize_capabilities(provider.capabilities())),
    )
    db = get_db()
    db.add(row)
    try:
        await db.commit()
    except IntegrityError as exc:
        await db.rollback()
        raise HarnessConflictError("A Harness with this name already exists.") from exc
    await db.refresh(row)
    return _catalogue_read(row, assigned_agents=0)


async def update_catalogue_harness(
    harness_id: UUID,
    data: HarnessCatalogUpdate,
) -> HarnessCatalogRead:
    row = await _catalogue_harness(harness_id)
    if row is None:
        raise LookupError("Harness not found.")
    if row.provider_code != "openai_messages":
        raise HarnessConflictError("Only OpenAI Messages configurations belong to this table.")
    db = get_db()
    assignments = await _assignments_for(row)
    await _require_unique_name(data.name, excluding=row.id)
    configuration_changed = (
        data.base_url != row.base_url
        or data.model != row.model
        or data.token is not None
        or data.settings != {"streams_ai_messages": True, **dict(row.settings or {})}
    )
    if configuration_changed:
        for assignment in assignments:
            await _require_switchable(assignment.agent_id)
    if not data.enabled and assignments:
        await _return_assignments_to_internal(row, assignments)
        assignments = []
    row.name = data.name
    row.enabled = data.enabled
    if configuration_changed:
        effective_token = (
            data.token if data.token is not None else _decrypt(row.api_token_encrypted)
        )
        base_url, model = await _validated_catalogue_values(
            base_url=data.base_url,
            token=effective_token,
            model=data.model,
        )
        row.base_url = base_url
        row.model = model
        row.api_token_encrypted = _encrypt(effective_token)
        row.settings = dict(data.settings)
        row.revision = int(row.revision or 0) + 1
        row.last_error = None
        for assignment in assignments:
            assignment.revision = row.revision
    try:
        await db.commit()
    except IntegrityError as exc:
        await db.rollback()
        raise HarnessConflictError("A Harness with this name already exists.") from exc
    await db.refresh(row)
    return _catalogue_read(row, assigned_agents=len(assignments))


async def delete_catalogue_harness(harness_id: UUID) -> None:
    row = await _catalogue_harness(harness_id)
    if row is None:
        raise LookupError("Harness not found.")
    if row.provider_code != "openai_messages":
        raise HarnessConflictError("Only OpenAI Messages configurations can be deleted.")
    assignments = await _assignments_for(row)
    await _return_assignments_to_internal(row, assignments)
    row.soft_delete()
    await get_db().commit()


async def probe_openai_harness(data: HarnessProbe) -> HarnessProbeResult:
    """Test one OpenAI Messages endpoint without exposing stored credentials."""

    token = data.token
    if data.harness_id is not None:
        row = await _catalogue_harness(data.harness_id)
        if row is None:
            raise LookupError("Harness not found.")
        if row.provider_code != "openai_messages":
            raise ValueError("Only OpenAI Messages Harnesses can be tested here.")
        if token is None:
            token = _decrypt(row.api_token_encrypted)
    from .openai_provider import probe_configuration

    base_url, models = await probe_configuration(base_url=data.base_url, token=token)
    return HarnessProbeResult(base_url=base_url, models=models)


async def get_for_agent(agent_id: int) -> HarnessRead:
    agent = await get_agent_record(agent_id)
    if agent is None:
        raise LookupError("Agent not found.")
    assignment = await _assignment_for_agent(agent_id)
    if assignment is None:
        code = agent.agent_driver if agent.agent_driver in embedded_driver_specs() else "internal"
        return internal_read(agent_id, code)
    if assignment.harness_id != agent.work_harness_id:
        raise HarnessConflictError("The agent Harness selection is inconsistent.")
    harness = await _harness_for_assignment(assignment)
    if harness is None:
        raise HarnessConflictError("The selected Harness no longer exists.")
    return _selection_read(assignment, harness)


async def resolve_target(agent: Agent) -> HarnessTarget | None:
    """Return ``None`` only for the local, container-free internal Harness."""

    assignment = await _assignment_for_agent(agent.id)
    if assignment is None:
        return None
    if assignment.harness_id != agent.work_harness_id:
        raise HarnessConflictError("The selected Harness does not exist or belongs elsewhere.")
    harness = await _harness_for_assignment(assignment)
    if harness is None:
        raise HarnessConflictError("The selected Harness configuration no longer exists.")
    return HarnessTarget(
        id=assignment.id,
        harness_id=harness.id,
        agent_id=assignment.agent_id,
        name=harness.name,
        provider_code=harness.provider_code,
        driver_code=harness.driver_code,
        base_url=assignment.runtime_base_url or harness.base_url,
        model=assignment.runtime_model or harness.model,
        revision=assignment.revision,
        status=cast(HarnessLifecycleStatus, assignment.lifecycle_status),
        max_parallel_work_items=provider.max_parallel_work_items,
        last_error=assignment.last_error,
        capabilities=_capabilities(assignment, harness),
        metadata={
            **{
                key: value
                for key, value in cast(Mapping[str, Any], assignment.provider_metadata or {}).items()
                if value is None or isinstance(value, (str, int, float, bool))
            },
            "authorization_enabled": bool(harness.enabled),
            "streams_ai_messages": (harness.settings or {}).get("streams_ai_messages") is not False,
        },
    )


async def execution_credentials(harness_id: UUID) -> HarnessCredentials:
    assignment = await get_db().get(AgentHarness, harness_id)
    if assignment is None or assignment.lifecycle_status != "ready":
        raise RuntimeError("The frozen Harness target is not ready.")
    harness = await _harness_for_assignment(assignment)
    if harness is None or not harness.enabled:
        raise RuntimeError("The frozen Harness configuration no longer exists.")
    base_url = assignment.runtime_base_url or harness.base_url
    model = assignment.runtime_model or harness.model
    if not base_url or not model:
        raise RuntimeError("The frozen Harness target has incomplete coordinates.")
    return HarnessCredentials(
        harness_id=assignment.id,
        catalogue_harness_id=harness.id,
        base_url=base_url,
        model=model,
        token=_decrypt(
            assignment.runtime_token_encrypted or harness.api_token_encrypted
        ),
    )


async def _require_switchable(agent_id: int) -> None:
    if await agent_has_open_work_items(agent_id):
        raise HarnessConflictError(
            "The Harness cannot change while this agent has non-terminal WorkItems."
        )


async def _return_assignments_to_internal(
    harness: Harness,
    assignments: list[AgentHarness],
) -> None:
    """Detach assignments without touching the external endpoint."""
    ordered = sorted(assignments, key=lambda assignment: assignment.agent_id)
    async with AsyncExitStack() as locks:
        for assignment in ordered:
            await locks.enter_async_context(agent_lock(assignment.agent_id))
        for assignment in ordered:
            await _require_switchable(assignment.agent_id)
        db = get_db()
        for assignment in ordered:
            current = await _assignment_for_agent(assignment.agent_id)
            if current is None or current.harness_id != harness.id:
                continue
            agent = await get_agent_record(current.agent_id)
            if agent is not None:
                agent.agent_driver = "internal"
                agent.work_harness_id = None
            await db.delete(current)
        await db.flush()


async def install(agent_id: int, data: HarnessSelectionUpdate) -> HarnessRead:
    """Select an existing, operator-configured endpoint in one transaction."""
    async with agent_lock(agent_id):
        await _require_switchable(agent_id)
        agent = await get_agent_record(agent_id)
        if agent is None:
            raise LookupError("Agent not found.")
        harness = await _catalogue_choice(data.harness_id)
        if harness is None:
            raise LookupError("Harness not found.")
        if not harness.enabled:
            raise HarnessConflictError("This Harness is disabled.")
        db = get_db()
        assignment = await _assignment_for_agent(agent_id)
        if assignment is not None and assignment.harness_id == harness.id:
            return _selection_read(assignment, harness)
        if assignment is not None:
            # Never keep the previous endpoint's frozen target or run grants alive.
            await db.delete(assignment)
            await db.flush()
        assignment = AgentHarness(agent_id=agent_id)
        db.add(assignment)
        assignment.harness_id = harness.id
        assignment.provider_code = provider.code
        assignment.lifecycle_status = "ready"
        assignment.revision = harness.revision
        assignment.runtime_base_url = None
        assignment.runtime_model = None
        assignment.runtime_token_encrypted = None
        assignment.capabilities = sorted(provider.capabilities())
        assignment.provider_metadata = {}
        assignment.last_error = None
        agent.work_harness_id = harness.id
        agent.agent_driver = provider.driver_code
        try:
            await db.commit()
        except IntegrityError as exc:
            await db.rollback()
            raise HarnessConflictError("This agent already owns a Harness assignment.") from exc
        return _selection_read(assignment, harness)


async def select_internal(agent_id: int, driver_code: str = "internal") -> HarnessRead:
    """Select an available embedded driver and detach any external assignment."""
    async with agent_lock(agent_id):
        selection = internal_read(agent_id, driver_code)
        if selection.lifecycle_status != "ready":
            raise HarnessConflictError("This embedded Harness is disabled.")
        await _require_switchable(agent_id)
        agent = await get_agent_record(agent_id)
        if agent is None:
            raise LookupError("Agent not found.")
        assignment = await _assignment_for_agent(agent_id)
        db = get_db()
        agent.work_harness_id = None
        agent.agent_driver = selection.driver_code
        if assignment is not None:
            await db.delete(assignment)
        await db.commit()
        return selection
