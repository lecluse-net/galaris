"""Provider-boundary qualification of the native, effect-free Lab loop."""

import builtins
from importlib.util import resolve_name
import json

import pytest
from sqlalchemy import select

from app.llm import structured_service
from app.llm.facade import read_inference
from app.llm.models import LLMCall, LLMInference
from tests import test_inference_lifecycle as lifecycle

runtime = lifecycle.runtime


@pytest.fixture
def forbid_recording_sdk(monkeypatch):
    attempted = []
    original_import = builtins.__import__

    def reject(name, globals=None, locals=None, fromlist=(), level=0):
        package = globals.get("__package__") if globals else None
        module = resolve_name("." * level + name, package) if level and package else name
        for candidate in (module, *(f"{module}.{attribute}" for attribute in (fromlist or ()))):
            if candidate == "app.llm.legacy_inference" or candidate == "pydantic_ai" or candidate.startswith("pydantic_ai."):
                attempted.append(candidate)
                raise ImportError("The recording path must not use a Pydantic AI adapter.")
        return original_import(name, globals, locals, fromlist, level)

    monkeypatch.setattr(builtins, "__import__", reject)
    yield
    assert attempted == []


@pytest.mark.asyncio
@pytest.mark.parametrize("protocol", ["chat", "responses"])
async def test_lab_loop_preserves_argument_scoped_receipts_and_progress(runtime, monkeypatch, protocol, forbid_recording_sdk):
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
async def test_typed_recording_callbacks_reject_invalid_arguments_without_spending_their_budget(runtime, forbid_recording_sdk):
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
    assert result.first_output_seconds is None and result.first_text_seconds is None
    assert "integer" in json.dumps(requests[1]["messages"])
    assert "default" in json.dumps(requests[1]["messages"])


@pytest.mark.asyncio
@pytest.mark.parametrize("with_tool", [False, True])
@pytest.mark.parametrize("subscription", [False, True])
async def test_recording_uses_first_meaningful_output_and_settled_cost(runtime, monkeypatch, with_tool, subscription, forbid_recording_sdk):
    from app.llm import rust_recording_tools

    db, llm, requests, mode = runtime
    llm.is_subscription = subscription
    await db.commit()
    effects = []

    async def record(objective: str) -> dict[str, str]:
        effects.append(objective)
        return {"status": "recorded", "objective": objective}

    mode.update(concurrent=True, tool_text_for=lambda _: "   ",
                tool_calls_for=lambda _: [("synthetic-work", "record", {"objective": "Synthetic report"})]
                if with_tool and len(requests) == 1 else [],
                outputs=["", "Work started."] if with_tool else ["   Work started."])
    monkeypatch.setattr(rust_recording_tools, "monotonic", lambda: float(len(requests)))
    result = await structured_service.run_text_with_tools(
        llm=llm, prompt="Synthetic request", system_prompt="Use recording only when requested.",
        tools=[record], tool_calls_limit=1, request_limit=2, measure_latency=True,
    )
    assert result.output.strip() == "Work started."
    assert effects == (["Synthetic report"] if with_tool else [])
    assert result.tool_calls == ([{"name": "record", "arguments": {"objective": "Synthetic report"}}] if with_tool else [])
    assert result.first_output_seconds == 1.0
    assert result.first_text_seconds == (2.0 if with_tool else 1.0)
    persisted = list(await db.scalars(select(LLMCall).where(LLMCall.llm_id == llm.id)))
    assert len(persisted) == (2 if with_tool else 1)
    assert all(call.is_subscription is subscription and call.inference_cost > 0 for call in persisted)
    assert result.cost == pytest.approx(sum(call.cost for call in persisted))
    assert (result.cost == 0) is subscription


@pytest.mark.asyncio
async def test_recording_fails_locally_when_the_runtime_is_incompatible(runtime, monkeypatch, forbid_recording_sdk):
    from app.llm import rust_recording_tools

    db, llm, requests, _ = runtime
    monkeypatch.setattr(rust_recording_tools, "recording_tools_binary", lambda: None)
    with pytest.raises(RuntimeError, match="Install or rebuild the matching backend runtime"):
        await structured_service.run_text_with_tools(llm=llm, prompt="Synthetic request",
            system_prompt="", tools=[])
    assert requests == []
    assert (await db.scalars(select(LLMCall).where(LLMCall.llm_id == llm.id))).all() == []
