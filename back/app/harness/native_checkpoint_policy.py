"""Pass durable envelopes to the Rust harness journal validator."""

import json
from typing import Any
from uuid import UUID

from app.agent import HarnessCheckpointError
from app.agent.contracts import AgentRunCheckpoint, CheckpointAssessment
from core import settings
from core.native_runtime import RuntimeFeature, run_core_rule, runtime_binary
from core.util import as_dict, get_encryption_service

_FEATURE = RuntimeFeature.HARNESS_CHECKPOINT_POLICY
_MAX_STORED_BYTES = (1 << 30) - 1


def assess_native_checkpoint(
    checkpoint: AgentRunCheckpoint, *, feature: RuntimeFeature = _FEATURE,
) -> CheckpointAssessment | None:
    if runtime_binary(feature) is None:
        return None
    response = _run(checkpoint, feature)
    return CheckpointAssessment.model_validate(response["assessment"])


def restore_native_task_checkpoint(checkpoint: AgentRunCheckpoint, task: UUID) -> dict[str, Any]:
    response = _run(checkpoint, RuntimeFeature.TASK_PRIVATE_CHECKPOINT, operation="restore_task", task=str(task))
    journal = as_dict(response.get("journal"))
    if not journal:
        raise HarnessCheckpointError("The saved Rust Task journal is invalid or belongs to another run.")
    return journal


def repair_internal_history(
    mode: str, history: list[Any], effects: list[dict[str, Any]],
    *, replacement: dict[str, Any] | None = None,
) -> dict[str, Any] | None:
    """Edit a historical journal in Rust without decoding opaque provider parts."""
    feature = RuntimeFeature.INTERNAL_CHECKPOINT_REPAIR
    if runtime_binary(feature) is None:
        return None
    raw = json.dumps({
        "message_history": history, "effects": effects, "replacement": replacement,
    }, ensure_ascii=False).encode()
    response = as_dict(json.loads(run_core_rule(
        "checkpoint-policy",
        {"operation": "repair_internal_history", "mode": mode, "checkpoint_size": len(raw)},
        feature=feature, binary_inputs=(raw,), max_attachment_bytes=_MAX_STORED_BYTES,
    )))
    if "repair_error" in response:
        raise HarnessCheckpointError("The historical checkpoint cannot safely reconcile its tool history.")
    return response


def _run(checkpoint: AgentRunCheckpoint, feature: RuntimeFeature, **options: str) -> dict[str, Any]:
    result = checkpoint.result
    raw = json.dumps({
        "driver_code": checkpoint.driver_code, "runtime_run_id": checkpoint.runtime_run_id,
        "status": checkpoint.status, "data": dict(checkpoint.data),
        "result": result.model_dump(mode="json") if result is not None else None,
    }, ensure_ascii=False).encode()
    request: dict[str, object] = {"checkpoint_size": len(raw), **options}
    if "sealed_task_loop" in checkpoint.data and settings.ENCRYPTION_MASTER_KEY:
        request["key"] = get_encryption_service().native_key()
    return as_dict(json.loads(run_core_rule(
        "checkpoint-policy", request, feature=feature,
        binary_inputs=(raw,), max_attachment_bytes=_MAX_STORED_BYTES,
    )))
