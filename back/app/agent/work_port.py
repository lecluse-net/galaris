"""Injected port to ``app.work`` durable persistence and scheduling.

The agent domain knows neither SQLAlchemy models nor concrete work services. The
adapter is registered when ``app.work`` loads and is then accessed through this narrow
facade.
"""

from __future__ import annotations

from typing import Any, Mapping, Protocol, Sequence
from uuid import UUID
from .scope_contracts import EffectDescriptorV1, ScopePreflightV1

from .contracts import (
    AgentRunEventV1,
    AgentWork,
    AgentWorkBlockers,
    AgentWorkDraft,
    AgentWorkState,
    AgentContextCapsule,
    ExecutionResult,
    WorkPhase,
    WorkTransition,
    WorkingResource,
    WorkingSet,
)


class WorkAmendmentUnavailableError(RuntimeError):
    """The durable Work changed and can no longer accept the requested amendment."""


class WorkAmendmentRevisionConflict(WorkAmendmentUnavailableError):
    """Re-read the target; a stale amendment must not create an implicit duplicate."""


class AgentWorkPort(Protocol):
    async def record_scope_preflight(self, work_id: UUID, *, agent_id: int,
        descriptor: EffectDescriptorV1 | None, tool_name: str,
        arguments: Mapping[str, object], operation_id: UUID | None = None,
        expected_scope_revision: int | None = None) -> ScopePreflightV1: ...
    async def save(self, work: AgentWork) -> AgentWork: ...
    async def refresh(self, work: AgentWork) -> AgentWork: ...
    async def create(self, draft: AgentWorkDraft) -> AgentWork: ...
    async def replace(self, draft: AgentWorkDraft, *, target_work_id: UUID,
                      expected_revision: int, action_key: str) -> tuple[AgentWork, bool]: ...
    async def get_by_id(self, work_id: UUID) -> AgentWork | None: ...
    async def inspect_states(self, work_ids: Sequence[UUID]) -> dict[UUID, AgentWorkState]: ...
    async def find_submissions(self, agent_id: int, keys: Sequence[str]) -> dict[str, UUID]: ...
    async def get_children(self, parent_id: UUID) -> list[AgentWork]: ...
    async def list_for_agent(self, agent_id: int, *, limit: int) -> list[AgentWork]: ...
    async def harness_blockers(self, agent_id: int) -> AgentWorkBlockers: ...
    async def force_terminate_paused_for_agent(
        self, agent_id: int
    ) -> AgentWorkBlockers: ...
    async def operational_state(self, work_id: UUID) -> Mapping[str, Any]: ...
    async def activate_agent_run(
        self, work: AgentWork, trace: Mapping[str, Any]
    ) -> UUID | None: ...
    async def persist_agent_run_state(
        self,
        work_id: UUID,
        *,
        expected_objective: str,
        expected_attempt_id: UUID | None = None,
        data_patch: Mapping[str, Any] | None = None,
        execution_result: ExecutionResult | None = None,
        checkpoint_base: tuple[int, dict[str, int]] | None = None,
    ) -> int | None: ...
    async def record_agent_run_activity(self, work_id: UUID, attempt_id: UUID, run_id: UUID) -> None: ...
    async def append_agent_run_event(self, event: AgentRunEventV1) -> None: ...
    async def get_working_set(self, work_id: UUID) -> WorkingSet: ...
    async def get_context_capsule(
        self, work: AgentWork
    ) -> AgentContextCapsule | None: ...
    async def freeze_context_capsule(
        self, work: AgentWork, capsule: AgentContextCapsule
    ) -> AgentContextCapsule: ...
    async def upsert_working_resource(
        self, work_id: UUID, resource: WorkingResource
    ) -> WorkingResource: ...
    async def amend(
        self,
        *,
        work_id: UUID,
        expected_revision: int,
        instruction: str,
        disposition: str,
        reason: str | None,
        source_kind: str,
        source_id: str,
        idempotency_key: str,
    ) -> AgentWork: ...
    def suspend(self, work: AgentWork, reason: str) -> None: ...
    def release(self, work: AgentWork, reason: str) -> bool: ...
    def clear_pauses(self, work: AgentWork) -> None: ...
    def is_paused_for(self, work: AgentWork, reason: str) -> bool: ...
    def is_held_by_user(self, work: AgentWork) -> bool: ...
    def has_terminal_outcome(self, work: AgentWork) -> bool: ...
    def transition(self, work: AgentWork, event: WorkTransition) -> WorkPhase: ...
    def schedule(self, work_id: UUID, *, fast: bool = False) -> None: ...
    def collab_context(self, work: AgentWork) -> str: ...
    def collab_rounds(self, work: AgentWork) -> int: ...
    async def suspend_on_pending_children(self, work: AgentWork) -> bool: ...
    async def suspend_on_pending_input(self, work: AgentWork) -> bool: ...
    async def resolve_from_peer_work(self, work: AgentWork) -> None: ...
    async def maybe_fan_in(self, parent_id: UUID | None) -> None: ...
    async def approval_action(self, work: AgentWork) -> str: ...
    async def list_planner_clarification_candidates(self) -> list[AgentWork]: ...
    async def claim_inline_execution(self, work_id: UUID) -> UUID: ...
    async def maintain_inline_execution(self, work_id: UUID, lease_token: UUID) -> None: ...
    async def finish_inline_execution(
        self,
        work_id: UUID,
        lease_token: UUID,
        *,
        error: str | None = None,
        cancelled: bool = False,
    ) -> None: ...


class _WorkPortProxy:
    PAUSE_AWAIT = "await"
    PAUSE_PLAN = "plan"
    PAUSE_CLARIFY = "clarify"
    PAUSE_CHILD = "child"
    PAUSE_APPROVAL = "approval"
    DELEGATED_KEY = "delegated"

    def __init__(self) -> None:
        self._implementation: AgentWorkPort | None = None

    def register(self, implementation: AgentWorkPort) -> None:
        self._implementation = implementation

    def _require(self) -> AgentWorkPort:
        if self._implementation is None:
            raise RuntimeError(
                "The app.work port is not registered; module bootstrap is incomplete."
            )
        return self._implementation

    async def save(self, work: AgentWork) -> AgentWork:
        return await self._require().save(work)

    async def refresh(self, work: AgentWork) -> AgentWork:
        return await self._require().refresh(work)

    async def create(self, draft: AgentWorkDraft) -> AgentWork:
        return await self._require().create(draft)

    async def replace(self, draft: AgentWorkDraft, *, target_work_id: UUID,
                      expected_revision: int, action_key: str) -> tuple[AgentWork, bool]:
        return await self._require().replace(draft, target_work_id=target_work_id,
            expected_revision=expected_revision, action_key=action_key)

    async def get_by_id(self, work_id: UUID) -> AgentWork | None:
        return await self._require().get_by_id(work_id)

    async def inspect_states(self, work_ids: Sequence[UUID]) -> dict[UUID, AgentWorkState]:
        return await self._require().inspect_states(work_ids)

    async def find_submissions(self, agent_id: int, keys: Sequence[str]) -> dict[str, UUID]:
        return await self._require().find_submissions(agent_id, keys)

    async def get_children(self, parent_id: UUID) -> list[AgentWork]:
        return await self._require().get_children(parent_id)

    async def list_for_agent(self, agent_id: int, *, limit: int) -> list[AgentWork]:
        return await self._require().list_for_agent(agent_id, limit=limit)

    async def harness_blockers(self, agent_id: int) -> AgentWorkBlockers:
        return await self._require().harness_blockers(agent_id)

    async def force_terminate_paused_for_agent(
        self, agent_id: int
    ) -> AgentWorkBlockers:
        return await self._require().force_terminate_paused_for_agent(agent_id)

    async def operational_state(self, work_id: UUID) -> Mapping[str, Any]:
        return await self._require().operational_state(work_id)

    async def activate_agent_run(
        self, work: AgentWork, trace: Mapping[str, Any]
    ) -> UUID | None:
        return await self._require().activate_agent_run(work, trace)

    async def persist_agent_run_state(
        self,
        work_id: UUID,
        *,
        expected_objective: str,
        expected_attempt_id: UUID | None = None,
        data_patch: Mapping[str, Any] | None = None,
        execution_result: ExecutionResult | None = None,
        checkpoint_base: tuple[int, dict[str, int]] | None = None,
    ) -> int | None:
        return await self._require().persist_agent_run_state(
            work_id,
            expected_objective=expected_objective,
            expected_attempt_id=expected_attempt_id,
            data_patch=data_patch,
            execution_result=execution_result,
            checkpoint_base=checkpoint_base,
        )

    async def record_agent_run_activity(self, work_id: UUID, attempt_id: UUID, run_id: UUID) -> None:
        await self._require().record_agent_run_activity(work_id, attempt_id, run_id)

    async def append_agent_run_event(self, event: AgentRunEventV1) -> None:
        await self._require().append_agent_run_event(event)

    async def get_working_set(self, work_id: UUID) -> WorkingSet:
        return await self._require().get_working_set(work_id)

    async def record_scope_preflight(self, work_id: UUID, *, agent_id: int,
        descriptor: EffectDescriptorV1 | None, tool_name: str,
        arguments: Mapping[str, object], operation_id: UUID | None = None,
        expected_scope_revision: int | None = None) -> ScopePreflightV1:
        return await self._require().record_scope_preflight(work_id, agent_id=agent_id,
            descriptor=descriptor, tool_name=tool_name, arguments=arguments,
            operation_id=operation_id, expected_scope_revision=expected_scope_revision)

    async def get_context_capsule(
        self, work: AgentWork
    ) -> AgentContextCapsule | None:
        return await self._require().get_context_capsule(work)

    async def freeze_context_capsule(
        self, work: AgentWork, capsule: AgentContextCapsule
    ) -> AgentContextCapsule:
        return await self._require().freeze_context_capsule(work, capsule)

    async def upsert_working_resource(
        self, work_id: UUID, resource: WorkingResource
    ) -> WorkingResource:
        return await self._require().upsert_working_resource(work_id, resource)

    async def amend(
        self,
        *,
        work_id: UUID,
        expected_revision: int,
        instruction: str,
        disposition: str,
        reason: str | None,
        source_kind: str,
        source_id: str,
        idempotency_key: str,
    ) -> AgentWork:
        return await self._require().amend(
            work_id=work_id,
            expected_revision=expected_revision,
            instruction=instruction,
            disposition=disposition,
            reason=reason,
            source_kind=source_kind,
            source_id=source_id,
            idempotency_key=idempotency_key,
        )

    def suspend(self, work: AgentWork, reason: str) -> None:
        self._require().suspend(work, reason)

    def release(self, work: AgentWork, reason: str) -> bool:
        return self._require().release(work, reason)

    def clear_pauses(self, work: AgentWork) -> None:
        self._require().clear_pauses(work)

    def is_paused_for(self, work: AgentWork, reason: str) -> bool:
        return self._require().is_paused_for(work, reason)

    def is_held_by_user(self, work: AgentWork) -> bool:
        return self._require().is_held_by_user(work)

    def has_terminal_outcome(self, work: AgentWork) -> bool:
        return self._require().has_terminal_outcome(work)

    def transition(self, work: AgentWork, event: WorkTransition) -> WorkPhase:
        return self._require().transition(work, event)

    def schedule(self, work_id: UUID, *, fast: bool = False) -> None:
        self._require().schedule(work_id, fast=fast)

    def collab_context(self, work: AgentWork) -> str:
        return self._require().collab_context(work)

    def collab_rounds(self, work: AgentWork) -> int:
        return self._require().collab_rounds(work)

    async def suspend_on_pending_children(self, work: AgentWork) -> bool:
        return await self._require().suspend_on_pending_children(work)

    async def suspend_on_pending_input(self, work: AgentWork) -> bool:
        return await self._require().suspend_on_pending_input(work)

    async def resolve_from_peer_work(self, work: AgentWork) -> None:
        await self._require().resolve_from_peer_work(work)

    async def maybe_fan_in(self, parent_id: UUID | None) -> None:
        await self._require().maybe_fan_in(parent_id)

    async def approval_action(self, work: AgentWork) -> str:
        return await self._require().approval_action(work)

    async def list_planner_clarification_candidates(self) -> list[AgentWork]:
        return await self._require().list_planner_clarification_candidates()

    async def claim_inline_execution(self, work_id: UUID) -> UUID:
        return await self._require().claim_inline_execution(work_id)

    async def maintain_inline_execution(self, work_id: UUID, lease_token: UUID) -> None:
        await self._require().maintain_inline_execution(work_id, lease_token)

    async def finish_inline_execution(
        self,
        work_id: UUID,
        lease_token: UUID,
        *,
        error: str | None = None,
        cancelled: bool = False,
    ) -> None:
        await self._require().finish_inline_execution(
            work_id,
            lease_token,
            error=error,
            cancelled=cancelled,
        )


work_port = _WorkPortProxy()


def register_work_port(implementation: AgentWorkPort) -> None:
    work_port.register(implementation)
