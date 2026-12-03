"""Provider-boundary qualification of the native, effect-free Lab loop."""

import json

import pytest
from sqlalchemy import select

from app.llm import legacy_inference, structured_service
from app.llm.facade import read_inference
from app.llm.models import LLMCall, LLMInference
from tests import test_inference_lifecycle as lifecycle

runtime = lifecycle.runtime


@pytest.mark.asyncio
@pytest.mark.parametrize("protocol", ["chat", "responses"])
async def test_lab_loop_preserves_argument_scoped_receipts_and_progress(runtime, monkeypatch, protocol):
    from app.lab.mechanism_registry import evaluate_mechanism, get_mechanism
    from app.llm import rust_recording_tools

    db, llm, requests, mode = runtime
    if protocol == "responses":
        llm.provider.base_url = "https://api.openai.com/v1"
        await db.commit()
    schema = {"type": "object", "properties": {"expected_revision": {"type": "integer"}, "uri": {"type": "string"}},
              "required": ["expected_revision", "uri"], "additionalProperties": False}
    arguments = [{}, {"expected_revision": 7, "uri": "document://wrong"},
                 {"expected_revision": 7, "uri": "document://synthetic"}]

    def calls(_body):
        index = len(requests) - 1
        return [(f"synthetic-{index}", "file_edit", arguments[index])] if index < len(arguments) else []

    def unexpected(*_args, **_kwargs):
        pytest.fail("The native recording loop must not construct an SDK model or agent")

    monkeypatch.setattr(legacy_inference, "PydanticAgent", unexpected)
    monkeypatch.setattr(legacy_inference, "build_model_for_llm", unexpected)
    monkeypatch.setattr(rust_recording_tools, "monotonic", lambda: float(len(requests)))
    mode.update(concurrent=True, tool_calls_for=calls, outputs=[""] * 3 + ["Verified correction."])
    observations = {}
    output, cost = await evaluate_mechanism(get_mechanism("task_executor"), input_data={
        "message": "Correct revision 7.", "available_tools": ["file_edit"], "tool_calls_limit": 3,
        "tool_catalog": [{"name": "file_edit", "parameters": schema}],
        "tool_responses": {"file_edit": [{"success": True, "revision": 8}]},
        "tool_response_arguments": {"file_edit": [{"uri": "document://synthetic", "expected_revision": 7}]},
    }, llm=llm, system_prompt_override="Synthetic recording tools only.", observations=observations)

    assert output["response"] == "Verified correction."
    assert [call["arguments"] for call in output["tool_calls"]] == arguments
    assert output["tool_results"][0]["result"]["error"] == "invalid_tool_arguments"
    assert output["tool_results"][1]["result"]["error"] == "simulation_fixture_unavailable"
    assert output["tool_results"][2]["result"] == {"success": True, "revision": 8}
    assert len(requests) == 4 and all(body.get("parallel_tool_calls") is False for body in requests)
    assert "invalid_tool_arguments" in json.dumps(requests[1])
    assert "simulation_fixture_unavailable" in json.dumps(requests[2])
    assert observations["performance"] == {
        "version": "lab-executor-stream/v1", "first_output_seconds": 1.0, "first_text_seconds": 4.0,
    }
    keys = list(await db.scalars(select(LLMInference.id)))
    assert len(keys) == 4
    for key in keys:
        exchange = await read_inference(key)
        assert exchange.request.rust_structured_turn and exchange.status == "completed"
        assert len(exchange.attempts[0].call_ids) == 1
    assert cost == pytest.approx(sum(await db.scalars(select(LLMCall.cost))))


@pytest.mark.asyncio
async def test_typed_recording_callbacks_reject_invalid_arguments_without_spending_their_budget(runtime):
    _, llm, requests, mode = runtime
    recorded = []

    async def record(value: int, *, label: str = "default") -> dict[str, object]:
        recorded.append((value, label))
        return {"value": value, "label": label}

    def calls(_body):
        if len(requests) == 1:
            return [("invalid", "record", {"value": "not an integer"}), ("valid", "record", {"value": 7})]
        return []

    mode.update(concurrent=True, tool_calls_for=calls, outputs=["", "Recorded."])
    result = await structured_service.run_text_with_tools(
        llm=llm, prompt="Record the number.", system_prompt="", tools=[record],
        request_limit=2, tool_calls_limit=1,
    )
    assert recorded == [(7, "default")]
    assert result.output == "Recorded."
    assert [call["arguments"] for call in result.tool_calls] == [{"value": "not an integer"}, {"value": 7}]
    assert "integer" in json.dumps(requests[1]["messages"])
    assert "default" in json.dumps(requests[1]["messages"])
