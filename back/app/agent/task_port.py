"""Injected port to ``app.task`` durable persistence and scheduling.

The agent domain knows neither SQLAlchemy models nor concrete task services. The
adapter is registered when ``app.task`` loads and is then accessed through this narrow
facade.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Mapping, Protocol, Sequence
from uuid import UUID
from .scope_contracts import EffectDescriptorV1, ScopePreflightV1

from .contracts import (
    AgentRunEventV1,
    AgentTask,
    AgentTaskBlockers,
    AgentTaskDraft,
    AgentTaskState,
    AgentContextCapsule,
    ExecutionResult,
    TaskPhase,
    TaskTransition,
    WorkingResource,
    WorkingSet,
)


class TaskAmendmentUnavailableError(RuntimeError):
    """The durable Task changed and can no longer accept the requested amendment."""


class TaskAmendmentRevisionConflict(TaskAmendmentUnavailableError):
    """Re-read the target; a stale amendment must not create an implicit duplicate."""


@dataclass(frozen=True)
class TaskExecutionAdmission:
    attempt_id: UUID
    first_execution: bool
    latest_run: Mapping[str, object] | None = None
    plan_release_attempt_id: UUID | None = None
    dispatch_release_attempt_id: UUID | None = None


@dataclass(frozen=True)
class PlanSubgroupActivation:
    task: AgentTask
    context: Mapping[str, object]


@dataclass(frozen=True)
class PlanMaterializationAnchor:
    ancestor: AgentTask
    step: int


@dataclass(frozen=True)
class InitialCollectionWave:
    inventory: Mapping[str, object]
    inventory_uri: str
    inventory_revision: int | None
    wave_size: int
    items: Sequence[Mapping[str, object]]


class AgentTaskPort(Protocol):
    async def record_scope_preflight(self, task_id: UUID, *, agent_id: int,
        descriptor: EffectDescriptorV1 | None, tool_name: str,
        arguments: Mapping[str, object], operation_id: UUID | None = None,
        expected_scope_revision: int | None = None) -> ScopePreflightV1: ...
    async def save(self, task: AgentTask) -> AgentTask: ...
    async def save_execution_route(self, task: AgentTask) -> AgentTask: ...
    async def install_initial_plan(
        self, task: AgentTask, plan: Mapping[str, object], result_contract: Mapping[str, object], *, cost: float,
    ) -> None: ...
    async def activate_plan_leaf(
        self, parent: AgentTask, child: AgentTask, step: int, context: Mapping[str, object],
    ) -> bool: ...
    async def advance_plan_leaf(
        self, parent: AgentTask, child: AgentTask, children: Sequence[AgentTask],
        step: int, context: Mapping[str, object],
    ) -> bool: ...
    async def splice_blocked_plan_recovery(
        self, parent: AgentTask, blocked: AgentTask, children: Sequence[AgentTask],
        *, inserted: Mapping[str, object], rationale: str, cost: float,
    ) -> bool: ...
    async def activate_initial_plan_group(
        self, parent: AgentTask, group: AgentTask, leaf: AgentTask, step: int,
        group_context: Mapping[str, object], leaf_context: Mapping[str, object],
        *, subgroup: PlanSubgroupActivation | None = None,
    ) -> bool: ...

    async def materialize_plan_children(
        self, parent: AgentTask, drafts: Sequence[AgentTaskDraft],
        *, anchor: PlanMaterializationAnchor | None = None,
    ) -> Sequence[AgentTask] | None: ...
    async def install_initial_collection_wave(
        self, task: AgentTask, discovery: AgentTask, wave: InitialCollectionWave,
    ) -> bool: ...
    async def advance_collection_wave(
        self, task: AgentTask, completed: AgentTask, *, cursor: int, wave_size: int,
        items: Sequence[Mapping[str, object]],
    ) -> bool: ...
    async def finalize_plan_success(
        self, task: AgentTask, children: Sequence[AgentTask], result: ExecutionResult,
        *, cost: float, child_cost: float, feedback: str | None,
    ) -> bool: ...
    async def refresh(self, task: AgentTask) -> AgentTask: ...
    async def create(self, draft: AgentTaskDraft) -> AgentTask: ...
    async def replace(self, draft: AgentTaskDraft, *, target_task_id: UUID,
                      expected_revision: int, action_key: str) -> tuple[AgentTask, bool]: ...
    async def get_by_id(self, task_id: UUID) -> AgentTask | None: ...
    async def inspect_states(self, task_ids: Sequence[UUID]) -> dict[UUID, AgentTaskState]: ...
    async def find_submissions(self, agent_id: int, keys: Sequence[str]) -> dict[str, UUID]: ...
    async def get_children(self, parent_id: UUID) -> list[AgentTask]: ...
    async def list_for_agent(self, agent_id: int, *, limit: int) -> list[AgentTask]: ...
    async def harness_blockers(self, agent_id: int) -> AgentTaskBlockers: ...
    async def force_terminate_paused_for_agent(
        self, agent_id: int
    ) -> AgentTaskBlockers: ...
    async def operational_state(self, task_id: UUID) -> Mapping[str, Any]: ...
    async def execution_admission(self, task: AgentTask) -> TaskExecutionAdmission | None: ...
    async def activate_agent_run(
        self, task: AgentTask, trace: Mapping[str, Any]
    ) -> UUID | None: ...
    async def persist_agent_run_state(
        self,
        task_id: UUID,
        *,
        expected_objective: str,
        expected_attempt_id: UUID | None = None,
        data_patch: Mapping[str, Any] | None = None,
        execution_result: ExecutionResult | None = None,
        checkpoint_base: tuple[int, dict[str, int]] | None = None,
        private_journal: Mapping[str, Any] | None = None,
    ) -> int | None: ...
    async def record_agent_run_activity(self, task_id: UUID, attempt_id: UUID, run_id: UUID) -> None: ...
    async def append_agent_run_event(self, event: AgentRunEventV1) -> None: ...
    async def get_working_set(self, task_id: UUID) -> WorkingSet: ...
    async def get_context_capsule(
        self, task: AgentTask
    ) -> AgentContextCapsule | None: ...
    async def freeze_context_capsule(
        self, task: AgentTask, capsule: AgentContextCapsule
    ) -> AgentContextCapsule: ...
    async def upsert_working_resource(
        self, task_id: UUID, resource: WorkingResource
    ) -> WorkingResource: ...
    async def amend(
        self,
        *,
        task_id: UUID,
        expected_revision: int,
        instruction: str,
        disposition: str,
        reason: str | None,
        source_kind: str,
        source_id: str,
        idempotency_key: str,
    ) -> AgentTask: ...
    def suspend(self, task: AgentTask, reason: str) -> None: ...
    def release(self, task: AgentTask, reason: str) -> bool: ...
    def clear_pauses(self, task: AgentTask) -> None: ...
    def is_paused_for(self, task: AgentTask, reason: str) -> bool: ...
    def is_held_by_user(self, task: AgentTask) -> bool: ...
    def has_terminal_outcome(self, task: AgentTask) -> bool: ...
    def transition(self, task: AgentTask, event: TaskTransition) -> TaskPhase: ...
    def schedule(self, task_id: UUID, *, fast: bool = False) -> None: ...
    def collab_context(self, task: AgentTask) -> str: ...
    def collab_rounds(self, task: AgentTask) -> int: ...
    async def suspend_on_pending_children(self, task: AgentTask) -> bool: ...
    async def suspend_on_pending_input(self, task: AgentTask) -> bool: ...
    async def resolve_from_peer_task(self, task: AgentTask) -> None: ...
    async def maybe_fan_in(self, parent_id: UUID | None) -> None: ...
    async def approval_action(self, task: AgentTask) -> str: ...
    async def list_planner_clarification_candidates(self) -> list[AgentTask]: ...
    async def claim_inline_execution(self, task_id: UUID) -> UUID: ...
    async def maintain_inline_execution(self, task_id: UUID, lease_token: UUID) -> None: ...
    async def finish_inline_execution(
        self,
        task_id: UUID,
        lease_token: UUID,
        *,
        error: str | None = None,
        cancelled: bool = False,
    ) -> None: ...


class _TaskPortProxy:
    PAUSE_AWAIT = "await"
    PAUSE_PLAN = "plan"
    PAUSE_CLARIFY = "clarify"
    PAUSE_CHILD = "child"
    PAUSE_APPROVAL = "approval"
    DELEGATED_KEY = "delegated"

    def __init__(self) -> None:
        self._implementation: AgentTaskPort | None = None

    def register(self, implementation: AgentTaskPort) -> None:
        self._implementation = implementation

    def _require(self) -> AgentTaskPort:
        if self._implementation is None:
            raise RuntimeError(
                "The app.task port is not registered; module bootstrap is incomplete."
            )
        return self._implementation

    async def save(self, task: AgentTask) -> AgentTask:
        return await self._require().save(task)

    async def save_execution_route(self, task: AgentTask) -> AgentTask:
        return await self._require().save_execution_route(task)

    async def install_initial_plan(
        self, task: AgentTask, plan: Mapping[str, object], result_contract: Mapping[str, object], *, cost: float,
    ) -> None:
        await self._require().install_initial_plan(task, plan, result_contract, cost=cost)

    async def activate_plan_leaf(
        self, parent: AgentTask, child: AgentTask, step: int, context: Mapping[str, object],
    ) -> bool:
        return await self._require().activate_plan_leaf(parent, child, step, context)

    async def advance_plan_leaf(
        self, parent: AgentTask, child: AgentTask, children: Sequence[AgentTask],
        step: int, context: Mapping[str, object],
    ) -> bool:
        return await self._require().advance_plan_leaf(parent, child, children, step, context)

    async def splice_blocked_plan_recovery(
        self, parent: AgentTask, blocked: AgentTask, children: Sequence[AgentTask],
        *, inserted: Mapping[str, object], rationale: str, cost: float,
    ) -> bool:
        return await self._require().splice_blocked_plan_recovery(
            parent, blocked, children, inserted=inserted, rationale=rationale, cost=cost)

    async def activate_initial_plan_group(
        self, parent: AgentTask, group: AgentTask, leaf: AgentTask, step: int,
        group_context: Mapping[str, object], leaf_context: Mapping[str, object],
        *, subgroup: PlanSubgroupActivation | None = None,
    ) -> bool:
        return await self._require().activate_initial_plan_group(
            parent, group, leaf, step, group_context, leaf_context, subgroup=subgroup,
        )

    async def materialize_plan_children(
        self, parent: AgentTask, drafts: Sequence[AgentTaskDraft],
        *, anchor: PlanMaterializationAnchor | None = None,
    ) -> Sequence[AgentTask] | None:
        return await self._require().materialize_plan_children(parent, drafts, anchor=anchor)

    async def install_initial_collection_wave(
        self, task: AgentTask, discovery: AgentTask, wave: InitialCollectionWave,
    ) -> bool:
        return await self._require().install_initial_collection_wave(task, discovery, wave)

    async def advance_collection_wave(
        self, task: AgentTask, completed: AgentTask, *, cursor: int, wave_size: int,
        items: Sequence[Mapping[str, object]],
    ) -> bool:
        return await self._require().advance_collection_wave(
            task, completed, cursor=cursor, wave_size=wave_size, items=items)

    async def finalize_plan_success(
        self, task: AgentTask, children: Sequence[AgentTask], result: ExecutionResult,
        *, cost: float, child_cost: float, feedback: str | None,
    ) -> bool:
        return await self._require().finalize_plan_success(
            task, children, result, cost=cost, child_cost=child_cost, feedback=feedback)

    async def refresh(self, task: AgentTask) -> AgentTask:
        return await self._require().refresh(task)

    async def create(self, draft: AgentTaskDraft) -> AgentTask:
        return await self._require().create(draft)

    async def replace(self, draft: AgentTaskDraft, *, target_task_id: UUID,
                      expected_revision: int, action_key: str) -> tuple[AgentTask, bool]:
        return await self._require().replace(draft, target_task_id=target_task_id,
            expected_revision=expected_revision, action_key=action_key)

    async def get_by_id(self, task_id: UUID) -> AgentTask | None:
        return await self._require().get_by_id(task_id)

    async def inspect_states(self, task_ids: Sequence[UUID]) -> dict[UUID, AgentTaskState]:
        return await self._require().inspect_states(task_ids)

    async def find_submissions(self, agent_id: int, keys: Sequence[str]) -> dict[str, UUID]:
        return await self._require().find_submissions(agent_id, keys)

    async def get_children(self, parent_id: UUID) -> list[AgentTask]:
        return await self._require().get_children(parent_id)

    async def list_for_agent(self, agent_id: int, *, limit: int) -> list[AgentTask]:
        return await self._require().list_for_agent(agent_id, limit=limit)

    async def harness_blockers(self, agent_id: int) -> AgentTaskBlockers:
        return await self._require().harness_blockers(agent_id)

    async def force_terminate_paused_for_agent(
        self, agent_id: int
    ) -> AgentTaskBlockers:
        return await self._require().force_terminate_paused_for_agent(agent_id)

    async def operational_state(self, task_id: UUID) -> Mapping[str, Any]:
        return await self._require().operational_state(task_id)

    async def execution_admission(self, task: AgentTask) -> TaskExecutionAdmission | None:
        return await self._require().execution_admission(task)

    async def activate_agent_run(
        self, task: AgentTask, trace: Mapping[str, Any]
    ) -> UUID | None:
        return await self._require().activate_agent_run(task, trace)

    async def persist_agent_run_state(
        self,
        task_id: UUID,
        *,
        expected_objective: str,
        expected_attempt_id: UUID | None = None,
        data_patch: Mapping[str, Any] | None = None,
        execution_result: ExecutionResult | None = None,
        checkpoint_base: tuple[int, dict[str, int]] | None = None,
        private_journal: Mapping[str, Any] | None = None,
    ) -> int | None:
        extras = {"private_journal": private_journal} if private_journal is not None else {}
        return await self._require().persist_agent_run_state(
            task_id,
            expected_objective=expected_objective,
            expected_attempt_id=expected_attempt_id,
            data_patch=data_patch,
            execution_result=execution_result,
            checkpoint_base=checkpoint_base,
            **extras,
        )

    async def record_agent_run_activity(self, task_id: UUID, attempt_id: UUID, run_id: UUID) -> None:
        await self._require().record_agent_run_activity(task_id, attempt_id, run_id)

    async def append_agent_run_event(self, event: AgentRunEventV1) -> None:
        await self._require().append_agent_run_event(event)

    async def get_working_set(self, task_id: UUID) -> WorkingSet:
        return await self._require().get_working_set(task_id)

    async def record_scope_preflight(self, task_id: UUID, *, agent_id: int,
        descriptor: EffectDescriptorV1 | None, tool_name: str,
        arguments: Mapping[str, object], operation_id: UUID | None = None,
        expected_scope_revision: int | None = None) -> ScopePreflightV1:
        return await self._require().record_scope_preflight(task_id, agent_id=agent_id,
            descriptor=descriptor, tool_name=tool_name, arguments=arguments,
            operation_id=operation_id, expected_scope_revision=expected_scope_revision)

    async def get_context_capsule(
        self, task: AgentTask
    ) -> AgentContextCapsule | None:
        return await self._require().get_context_capsule(task)

    async def freeze_context_capsule(
        self, task: AgentTask, capsule: AgentContextCapsule
    ) -> AgentContextCapsule:
        return await self._require().freeze_context_capsule(task, capsule)

    async def upsert_working_resource(
        self, task_id: UUID, resource: WorkingResource
    ) -> WorkingResource:
        return await self._require().upsert_working_resource(task_id, resource)

    async def amend(
        self,
        *,
        task_id: UUID,
        expected_revision: int,
        instruction: str,
        disposition: str,
        reason: str | None,
        source_kind: str,
        source_id: str,
        idempotency_key: str,
    ) -> AgentTask:
        return await self._require().amend(
            task_id=task_id,
            expected_revision=expected_revision,
            instruction=instruction,
            disposition=disposition,
            reason=reason,
            source_kind=source_kind,
            source_id=source_id,
            idempotency_key=idempotency_key,
        )

    def suspend(self, task: AgentTask, reason: str) -> None:
        self._require().suspend(task, reason)

    def release(self, task: AgentTask, reason: str) -> bool:
        return self._require().release(task, reason)

    def clear_pauses(self, task: AgentTask) -> None:
        self._require().clear_pauses(task)

    def is_paused_for(self, task: AgentTask, reason: str) -> bool:
        return self._require().is_paused_for(task, reason)

    def is_held_by_user(self, task: AgentTask) -> bool:
        return self._require().is_held_by_user(task)

    def has_terminal_outcome(self, task: AgentTask) -> bool:
        return self._require().has_terminal_outcome(task)

    def transition(self, task: AgentTask, event: TaskTransition) -> TaskPhase:
        return self._require().transition(task, event)

    def schedule(self, task_id: UUID, *, fast: bool = False) -> None:
        self._require().schedule(task_id, fast=fast)

    def collab_context(self, task: AgentTask) -> str:
        return self._require().collab_context(task)

    def collab_rounds(self, task: AgentTask) -> int:
        return self._require().collab_rounds(task)

    async def suspend_on_pending_children(self, task: AgentTask) -> bool:
        return await self._require().suspend_on_pending_children(task)

    async def suspend_on_pending_input(self, task: AgentTask) -> bool:
        return await self._require().suspend_on_pending_input(task)

    async def resolve_from_peer_task(self, task: AgentTask) -> None:
        await self._require().resolve_from_peer_task(task)

    async def maybe_fan_in(self, parent_id: UUID | None) -> None:
        await self._require().maybe_fan_in(parent_id)

    async def approval_action(self, task: AgentTask) -> str:
        return await self._require().approval_action(task)

    async def list_planner_clarification_candidates(self) -> list[AgentTask]:
        return await self._require().list_planner_clarification_candidates()

    async def claim_inline_execution(self, task_id: UUID) -> UUID:
        return await self._require().claim_inline_execution(task_id)

    async def maintain_inline_execution(self, task_id: UUID, lease_token: UUID) -> None:
        await self._require().maintain_inline_execution(task_id, lease_token)

    async def finish_inline_execution(
        self,
        task_id: UUID,
        lease_token: UUID,
        *,
        error: str | None = None,
        cancelled: bool = False,
    ) -> None:
        await self._require().finish_inline_execution(
            task_id,
            lease_token,
            error=error,
            cancelled=cancelled,
        )


task_port = _TaskPortProxy()


def register_task_port(implementation: AgentTaskPort) -> None:
    task_port.register(implementation)
