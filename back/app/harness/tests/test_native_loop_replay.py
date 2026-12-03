"""A divergent provider replay must stop before dispatching its first tool."""

import base64
import json
from uuid import uuid4

import pytest

from core.native_runtime import RuntimeFeature, capture_native_command, runtime_binary


def _wire(*frames):
    return b"".join(json.dumps(frame).encode() + b"\n" for frame in frames)


def _provider(*calls):
    if calls:
        delta = {"tool_calls": [
            {"index": index, "type": "function", "id": call_id,
             "function": {"name": "save", "arguments": json.dumps({"target": target})}}
            for index, (call_id, target) in enumerate(calls)
        ]}
    else:
        delta = {"content": "Finished"}
    event = {"choices": [{"index": 0, "delta": delta, "finish_reason": "tool_calls" if calls else "stop"}]}
    return _wire({"chunk": base64.b64encode(f"data: {json.dumps(event)}\n\ndata: [DONE]\n\n".encode()).decode()},
                 {"kind": "end"})


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", [
    "changed_second_call", "extra_in_closed_turn", "omitted_receipt", "premature_answer",
    "forged_rebind", "tail_can_finish_its_batch",
])
async def test_packaged_loop_fences_the_saved_provider_turn_before_dispatch(scenario):
    binary = runtime_binary(RuntimeFeature.HARNESS_LOOP_REPLAY)
    assert binary is not None
    active, past = str(uuid4()), str(uuid4())
    first, second = str(uuid4()), str(uuid4())
    receipts = [{"call_id": "c1", "name": "save", "arguments": {"target": "one"}, "operation_id": first,
                 "policy": "non_idempotent"}]
    if scenario in {"changed_second_call", "omitted_receipt"}:
        receipts.append({**receipts[0], "call_id": "c2", "arguments": {"target": "two"}, "operation_id": second})
    if scenario in {"premature_answer", "forged_rebind"}:
        receipts = []
    slots = [{"id": str(uuid4()), "attempt_id": past, "receipts": receipts}]
    if scenario in {"extra_in_closed_turn", "premature_answer", "forged_rebind"}:
        slots.append({"id": str(uuid4()), "attempt_id": past, "receipts": []})
    snapshot = json.dumps({"slots": slots, "policies": {"save": "non_idempotent"}}).encode()
    request = {
        "prompt": "Synthetic", "instructions": "", "protocol": "chat",
        "tools": [{"name": "save", "parameters": {"required": ["target"], "properties": {"target": {"type": "string"}}}}],
        "tool_limit": 3, "request_limit": 3, "recover_inferences": True,
        "replay": {"attempt_id": active, "size": len(snapshot)},
    }
    evidence = {"kind": "inference-slot", "provider_state": "completed"}
    if scenario == "forged_rebind":
        # A stale adapter cannot authorize a rebind by claiming this is the tail.
        evidence.update(provider_state="unsubmitted", new_lease=True, tail=True, tool_receipts=False)
    incoming = snapshot + _wire(evidence)
    if scenario != "forged_rebind":
        calls = {
            "changed_second_call": [("c1", "one"), ("c2", "changed")],
            "extra_in_closed_turn": [("c1", "one"), ("c2", "two")],
            "omitted_receipt": [("c1", "one")],
            "premature_answer": [],
            "tail_can_finish_its_batch": [("c1", "one"), ("c2", "two")],
        }[scenario]
        incoming += _provider(*calls)
    if scenario == "tail_can_finish_its_batch":
        incoming += _wire(
            {"kind": "receipt", "call_id": "c1", "content": '"one"'},
            {"kind": "receipt", "call_id": "c2", "content": '"two"'},
            {"kind": "inference-slot", "provider_state": "new"},
        ) + _provider()
    code, stdout, stderr = await capture_native_command(
        binary, "task-effects", _wire(request) + incoming, env={}, timeout=10,
    )
    frames = [json.loads(line) for line in stdout.splitlines()]
    assert frames[0]["saved_inference"] == slots[0]["id"]
    tool_frames = [frame for frame in frames if frame["kind"] == "tool"]
    if scenario == "tail_can_finish_its_batch":
        assert code == 0, stderr
        assert [(frame["ordinal"], frame["saved_operation"]) for frame in tool_frames] == [(0, first), (1, None)]
        assert frames[-1] == {"kind": "complete", "slot": 1, "text": "Finished"}
    else:
        assert code != 0 and not tool_frames
        if scenario == "forged_rebind":
            assert frames[-1] == {"kind": "inference-admission", "decision": "reject"}
        else:
            assert frames[-1]["kind"] == "replay-rejected"
            assert "saved" in frames[-1]["reason"]
