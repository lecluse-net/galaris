"""Transport for Task-owned durable PLAN transactions."""

from collections.abc import Awaitable, Callable, Mapping, Sequence
from dataclasses import dataclass
from json import dumps
from typing import Literal, cast
from uuid import UUID, uuid4

from pydantic import BaseModel

from core.database import NativePostgresCommand, NativePostgresError, committed_native_write, notify_committed_update
from core.native_runtime import NativeProcess, RuntimeFeature
from core.user import get_current_user_id
from .models import Task

InstallState = Literal["installed", "replayed", "stale"]
ActivationState = Literal["activated", "replayed", "stale"]

_writer = NativePostgresCommand("task-plan-install", RuntimeFeature.TASK_PLAN_INSTALL)


def supported() -> bool:
    return _writer.supported()


def activation_supported() -> bool:
    return _writer.supported(RuntimeFeature.TASK_PLAN_LEAF_ACTIVATION)


def advance_plan_leaf_supported() -> bool:
    return _writer.supported(RuntimeFeature.TASK_PLAN_ADVANCE_LEAF)


def blocked_plan_recovery_supported() -> bool:
    return _writer.supported(RuntimeFeature.TASK_PLAN_BLOCKED_RECOVERY)


def _group_feature(recursive: bool) -> RuntimeFeature:
    return (RuntimeFeature.TASK_PLAN_RECURSIVE_BOOTSTRAP if recursive
            else RuntimeFeature.TASK_PLAN_GROUP_BOOTSTRAP)


def group_bootstrap_supported(*, recursive: bool = False) -> bool:
    return _writer.supported(_group_feature(recursive))


def _materialization_feature(descendants: bool) -> RuntimeFeature:
    return (RuntimeFeature.TASK_PLAN_DESCENDANT_MATERIALIZATION if descendants
            else RuntimeFeature.TASK_PLAN_MATERIALIZATION)


def materialization_supported(*, descendants: bool = False) -> bool:
    return _writer.supported(_materialization_feature(descendants))


def initial_collection_wave_supported() -> bool:
    return _writer.supported(RuntimeFeature.TASK_PLAN_INITIAL_COLLECTION_WAVE)


def next_collection_wave_supported() -> bool:
    return _writer.supported(RuntimeFeature.TASK_PLAN_NEXT_COLLECTION_WAVE)


def finalize_plan_success_supported() -> bool:
    return _writer.supported(RuntimeFeature.TASK_PLAN_FINALIZE_SUCCESS)


async def _replay_on_transport_failure[T](exchange: Callable[[], Awaitable[T]]) -> T:
    try:
        return await exchange()
    except (OSError, RuntimeError) as original:
        # A lost ACK does not prove that the transaction failed. Re-observe
        # the same operation without allocating a new identity.
        try:
            return await exchange()
        except (OSError, RuntimeError) as retry:
            raise original from retry


class _Installed(BaseModel):
    state: InstallState


async def _decode(process: NativeProcess) -> _Installed:
    frame = await process.receive("settled", "error", timeout=30)
    if frame["kind"] == "error":
        raise NativePostgresError(str(frame["message"]))
    return _Installed.model_validate(frame["outcome"])


async def install(
    task: UUID, lease: UUID, revision: int, objective: str | None, base_cost: float,
    cost: float, plan: Mapping[str, object], result_contract: Mapping[str, object],
) -> InstallState:
    async def write() -> InstallState:
        result = await _writer.call({
            "task": str(task), "lease": str(lease), "revision": revision, "objective": objective,
            "base_cost": base_cost, "cost": cost, "plan": dict(plan),
            "result_contract": dict(result_contract), "actor": get_current_user_id(),
        }, _decode)
        if result.state == "installed":
            notify_committed_update(Task, ("plan", "data", "cost", "revision", "updated_at", "updated_by"))
        return result.state

    return await committed_native_write(write)


def initial_collection_wave_request(
    task: Task, discovery: Task, lease: UUID, root: UUID, root_step: int, *,
    inventory: Mapping[str, object], inventory_uri: str, inventory_revision: int | None,
    wave_size: int, items: Sequence[Mapping[str, object]],
) -> dict[str, object] | None:
    request: dict[str, object] = {
        "operation": "initialize_collection_wave", "task": str(task.id), "revision": task.revision,
        "root": str(root), "root_step": root_step, "lease": str(lease),
        "discovery": str(discovery.id), "discovery_revision": discovery.revision,
        "original_plan": task.plan, "inventory": dict(inventory), "inventory_uri": inventory_uri,
        "inventory_revision": inventory_revision, "wave_size": wave_size,
        "items": [dict(item) for item in items], "actor": get_current_user_id(),
    }
    return request if len(dumps(request, ensure_ascii=False).encode()) < 16 * 1024 * 1024 else None


async def _decode_initial_collection_wave(process: NativeProcess) -> _Installed:
    return await _decode(process)


async def initialize_collection_wave(request: dict[str, object]) -> InstallState:
    async def exchange() -> _Installed:
        return await _writer.call(request, _decode_initial_collection_wave, feature=RuntimeFeature.TASK_PLAN_INITIAL_COLLECTION_WAVE)

    async def write() -> InstallState:
        result = await _replay_on_transport_failure(exchange)
        if result.state != "stale":
            notify_committed_update(Task, ("plan", "revision", "updated_at", "updated_by"))
        return result.state

    return await committed_native_write(write)


def next_collection_wave_request(
    task: Task, completed: Task, lease: UUID, root: UUID, root_step: int,
    cursor: int, wave_size: int, items: Sequence[Mapping[str, object]],
) -> dict[str, object] | None:
    plan = task.plan or {}
    raw_manifest: object = plan.get("inventory")
    raw_steps: object = plan.get("steps")
    uri: object = plan.get("inventory_uri")
    inventory_revision: object = plan.get("inventory_revision")
    if (not isinstance(uri, str) or not uri.startswith("data://") or len(uri) != 43
            or not isinstance(raw_manifest, Mapping) or not isinstance(raw_steps, list)
            or type(inventory_revision) is not int or inventory_revision <= 0
            or cursor < 1 or plan.get("cursor") != cursor
            or "failure_task_id" in plan or not 1 <= wave_size <= 250):
        return None
    manifest = cast(Mapping[str, object], raw_manifest)
    raw_entries = manifest.get("items")
    if not isinstance(raw_entries, list):
        return None
    entries = cast(list[object], raw_entries)
    original_steps = cast(list[object], raw_steps)
    if cursor + 1 != len(original_steps) or not cursor < len(entries) <= 1000:
        return None
    steps = [*original_steps[1:], *items]
    if len(items) != min(wave_size, len(entries) - cursor) or any(
        not isinstance(step, Mapping) or not isinstance(entry, Mapping)
        or cast(Mapping[str, object], step).get("collection_key") != cast(Mapping[str, object], entry).get("key")
        for step, entry in zip(steps, entries)
    ):
        return None
    result = completed.execution_result or {}
    if result.get("success") is not True:
        return None
    request: dict[str, object] = {
        "operation": "advance_collection_wave", "task": str(task.id), "revision": task.revision,
        "root": str(root), "root_step": root_step, "lease": str(lease), "cursor": cursor,
        "completed": str(completed.id), "completed_revision": completed.revision,
        "completion": {"success": True, "result": result.get("result"), "feedback": completed.feedback,
                       "objective_blocker": (completed.data or {}).get("objective_blocker")},
        "original_plan": plan, "wave_size": wave_size, "items": [dict(item) for item in items],
        "actor": get_current_user_id(),
    }
    return request if len(dumps(request, ensure_ascii=False).encode()) < 16 * 1024 * 1024 else None


async def _decode_next_collection_wave(process: NativeProcess) -> _Installed:
    return await _decode(process)


async def advance_collection_wave(request: dict[str, object]) -> InstallState:
    async def exchange() -> _Installed:
        return await _writer.call(request, _decode_next_collection_wave, feature=RuntimeFeature.TASK_PLAN_NEXT_COLLECTION_WAVE)

    async def write() -> InstallState:
        result = await _replay_on_transport_failure(exchange)
        if result.state != "stale":
            notify_committed_update(Task, ("plan", "revision", "updated_at", "updated_by"))
        return result.state

    return await committed_native_write(write)


def _terminal_leaf_evidence(children: Sequence[tuple[int, Task]]) -> list[dict[str, object]]:
    entries: list[dict[str, object]] = []
    for step, child in children:
        body = child.execution_result or {}
        data = child.data or {}
        entries.append({
            "id": str(child.id), "step": step, "revision": child.revision, "cost": child.cost,
            "evidence": {
                "label": child.label, "feedback": child.feedback, "result": body.get("result"),
                "success": body.get("success"), "tools_used": body.get("tools_used"),
                "objective_blocker": data.get("objective_blocker"),
                "skipped": data.get("plan_skipped"), "recovered": data.get("plan_blocked_recovered"),
            },
        })
    return entries


def plan_success_request(
    task: Task, lease: UUID, children: Sequence[tuple[int, Task]], result: Mapping[str, object],
    *, cost: float, child_cost: float, feedback: str | None,
) -> dict[str, object] | None:
    request: dict[str, object] = {
        "operation": "finalize_plan_success", "task": str(task.id), "lease": str(lease),
        "revision": task.revision, "objective": task.objective, "original_plan": task.plan,
        "original_data": task.data, "base_cost": task.cost, "cost": cost, "child_cost": child_cost,
        "feedback": feedback, "result": dict(result), "children": _terminal_leaf_evidence(children),
        "actor": get_current_user_id(),
    }
    return request if len(dumps(request, ensure_ascii=False).encode()) < 16 * 1024 * 1024 else None


async def _decode_plan_success(process: NativeProcess) -> _Installed:
    return await _decode(process)


async def finalize_plan_success(request: dict[str, object]) -> InstallState:
    async def exchange() -> _Installed:
        return await _writer.call(request, _decode_plan_success, feature=RuntimeFeature.TASK_PLAN_FINALIZE_SUCCESS)

    async def write() -> InstallState:
        result = await _replay_on_transport_failure(exchange)
        if result.state != "stale":
            notify_committed_update(Task, ("status", "data", "plan", "cost", "feedback", "execution_result",
                                           "lifecycle_timing", "revision", "updated_at", "updated_by"))
        return result.state

    return await committed_native_write(write)


class _Activation(BaseModel):
    state: ActivationState


async def _decode_activation(process: NativeProcess) -> _Activation:
    frame = await process.receive("settled", "error", timeout=30)
    if frame["kind"] == "error":
        raise NativePostgresError(str(frame["message"]))
    return _Activation.model_validate(frame["outcome"])


async def activate_leaf(
    parent: UUID, parent_revision: int, lease: UUID, child: UUID, child_revision: int,
    step: int, context: Mapping[str, object],
) -> ActivationState:
    request: dict[str, object] = {
        "operation": "activate_leaf", "operation_id": str(uuid4()), "parent": str(parent),
        "parent_revision": parent_revision, "lease": str(lease), "child": str(child),
        "child_revision": child_revision, "step": step, "context": dict(context), "actor": get_current_user_id(),
    }

    async def exchange() -> _Activation:
        return await _writer.call(request, _decode_activation, feature=RuntimeFeature.TASK_PLAN_LEAF_ACTIVATION)

    async def write() -> ActivationState:
        result = await _replay_on_transport_failure(exchange)
        if result.state != "stale":
            notify_committed_update(Task, ("status", "paused", "data", "lifecycle_timing", "revision", "updated_at", "updated_by"))
        return result.state

    return await committed_native_write(write)


def advance_plan_leaf_request(
    parent: Task, child: Task, lease: UUID, completed: Sequence[tuple[int, Task]],
    step: int, context: Mapping[str, object],
) -> dict[str, object] | None:
    request: dict[str, object] = {
        "operation": "advance_leaf", "operation_id": str(uuid4()), "parent": str(parent.id),
        "parent_revision": parent.revision, "lease": str(lease), "child": str(child.id),
        "child_revision": child.revision, "step": step, "context": dict(context),
        "original_plan": parent.plan, "original_data": parent.data,
        "completed": _terminal_leaf_evidence(completed), "actor": get_current_user_id(),
    }
    return request if len(dumps(request, ensure_ascii=False).encode()) < 16 * 1024 * 1024 else None


async def _decode_plan_leaf_advance(process: NativeProcess) -> _Activation:
    return await _decode_activation(process)


async def advance_plan_leaf(request: dict[str, object]) -> ActivationState:
    async def exchange() -> _Activation:
        return await _writer.call(request, _decode_plan_leaf_advance, feature=RuntimeFeature.TASK_PLAN_ADVANCE_LEAF)

    async def write() -> ActivationState:
        result = await _replay_on_transport_failure(exchange)
        if result.state != "stale":
            notify_committed_update(Task, ("status", "paused", "plan", "data", "lifecycle_timing",
                                           "revision", "updated_at", "updated_by"))
        return result.state

    return await committed_native_write(write)


def blocked_plan_recovery_request(
    parent: Task, blocked: Task, lease: UUID, suffix: Sequence[tuple[int, Task]],
    *, inserted: Mapping[str, object], rationale: str, cost: float,
) -> dict[str, object] | None:
    request: dict[str, object] = {
        "operation": "splice_blocked_recovery", "parent": str(parent.id), "lease": str(lease),
        "revision": parent.revision, "original_plan": parent.plan, "original_data": parent.data,
        "base_cost": parent.cost, "cost": cost, "inserted": dict(inserted), "rationale": rationale,
        "blocked": _terminal_leaf_evidence([(0, blocked)])[0],
        "suffix": [{"id": str(child.id), "step": step, "revision": child.revision} for step, child in suffix],
        "actor": get_current_user_id(),
    }
    return request if len(dumps(request, ensure_ascii=False).encode()) < 16 * 1024 * 1024 else None


async def _decode_blocked_plan_recovery(process: NativeProcess) -> _Installed:
    return await _decode(process)


async def splice_blocked_plan_recovery(request: dict[str, object]) -> InstallState:
    async def exchange() -> _Installed:
        return await _writer.call(request, _decode_blocked_plan_recovery, feature=RuntimeFeature.TASK_PLAN_BLOCKED_RECOVERY)

    async def write() -> InstallState:
        result = await _replay_on_transport_failure(exchange)
        if result.state != "stale":
            notify_committed_update(Task, ("data", "plan", "cost", "revision", "updated_at", "updated_by"))
        return result.state

    return await committed_native_write(write)


@dataclass(frozen=True)
class PreparedSubgroup:
    task: Task
    first_step: Mapping[str, object]
    context: Mapping[str, object]


def group_bootstrap_request(parent: Task, lease: UUID, group: Task, leaf: Task, step: int,
                            root_step: Mapping[str, object], first_step: Mapping[str, object],
                            group_context: Mapping[str, object], leaf_context: Mapping[str, object], *,
                            subgroup: PreparedSubgroup | None = None) -> dict[str, object] | None:
    request: dict[str, object] = {
        "operation": "activate_initial_group", "operation_id": str(uuid4()), "lease": str(lease),
        "parent": str(parent.id), "parent_revision": parent.revision, "step": step,
        "group": str(group.id), "group_revision": group.revision, "root_step": dict(root_step),
        "leaf": str(leaf.id), "leaf_revision": leaf.revision, "first_step": dict(first_step),
        "group_context": dict(group_context), "leaf_context": dict(leaf_context), "actor": get_current_user_id(),
    }
    if subgroup is not None:
        request["operation"] = "activate_initial_branch"
        request["subgroup"] = {"id": str(subgroup.task.id), "revision": subgroup.task.revision,
                               "first_step": dict(subgroup.first_step), "context": dict(subgroup.context)}
    return request if len(dumps(request, ensure_ascii=False).encode()) < 16 * 1024 * 1024 else None


async def _decode_group_bootstrap(process: NativeProcess) -> _Activation:
    return await _decode_activation(process)


async def activate_initial_group(request: dict[str, object]) -> ActivationState:
    feature = _group_feature(request.get("operation") == "activate_initial_branch")

    async def exchange() -> _Activation:
        return await _writer.call(request, _decode_group_bootstrap, feature=feature)

    async def write() -> ActivationState:
        result = await _replay_on_transport_failure(exchange)
        if result.state != "stale":
            notify_committed_update(Task, ("status", "paused", "data", "lifecycle_timing", "revision", "updated_at", "updated_by"))
        return result.state

    return await committed_native_write(write)


class _PreparedChild(BaseModel):
    id: UUID
    index: int
    label: str
    objective: str | None
    media_type: str
    phase: str
    ai: bool
    effort: str
    reasoning_effort: str | None
    goal: UUID | None
    topic: UUID | None
    contact: UUID | None
    requester: int | None
    connection: int | None
    platform: str | None
    room: str | None
    data: dict[str, object]
    plan: dict[str, object] | None


class PreparedMaterializationAnchor(BaseModel):
    id: UUID
    revision: int
    step: int
    scope: object
    step_snapshot: dict[str, object]


class _MaterializationRequest(BaseModel):
    operation: Literal["materialize_children", "materialize_initial_descendants"] = "materialize_children"
    parent: UUID
    revision: int
    lease: UUID
    scope: object
    messages: list[dict[str, object]] | None
    children: list[_PreparedChild]
    actor: int | None
    anchor: PreparedMaterializationAnchor | None = None


def materialization_request(parent: UUID, revision: int, lease: UUID, scope: object,
                            children: Sequence[Task], *, anchor: PreparedMaterializationAnchor | None = None,
                            ) -> dict[str, object] | None:
    if not children:
        return None
    messages = children[0].messages
    rows: list[_PreparedChild] = []
    for child in children:
        data = dict(child.data or {})
        index = data.get("plan_step")
        if type(index) is not int or child.messages != messages:
            return None
        rows.append(_PreparedChild(
            id=child.id, index=index, label=child.label, objective=child.objective,
            media_type=child.objective_media_type, phase=child.status.value, ai=child.ai,
            effort=child.effort, reasoning_effort=child.reasoning_effort_override,
            goal=child.goal_id, topic=child.topic_id, contact=child.contact_memory_item_id,
            requester=child.requester_user_id, connection=child.messenger_connection_id,
            platform=child.message_platform, room=child.message_group_id, data=data, plan=child.plan,
        ))
    request: dict[str, object] = _MaterializationRequest(
        operation="materialize_children" if anchor is None else "materialize_initial_descendants",
        parent=parent, revision=revision, lease=lease, scope=scope, children=rows,
        messages=[message.model_dump(mode="json") for message in messages] if messages is not None else None,
        actor=get_current_user_id(), anchor=anchor,
    ).model_dump(mode="json", exclude={"anchor"} if anchor is None else None)
    # Very large historical payloads cannot fit the runtime's line frame.
    return request if len(dumps(request, ensure_ascii=False).encode()) < 16 * 1024 * 1024 else None


class MaterializationResult(BaseModel):
    state: Literal["materialized", "replayed", "stale"]
    children: list[UUID] = []
    created: list[UUID] = []


async def _decode_materialization(process: NativeProcess) -> MaterializationResult:
    frame = await process.receive("settled", "error", timeout=30)
    if frame["kind"] == "error":
        raise NativePostgresError(str(frame["message"]))
    return MaterializationResult.model_validate(frame["outcome"])


async def materialize_children(request: dict[str, object]) -> MaterializationResult:
    feature = _materialization_feature(request.get("operation") == "materialize_initial_descendants")

    async def exchange() -> MaterializationResult:
        return await _writer.call(request, _decode_materialization, feature=feature)

    async def write() -> MaterializationResult:
        result = await _replay_on_transport_failure(exchange)
        if result.created:
            notify_committed_update(Task, ("status", "paused", "agent_id", "attempt_count", "lease_token"))
        return result

    return await committed_native_write(write)
