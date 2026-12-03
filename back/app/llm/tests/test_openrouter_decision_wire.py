"""Historical Decision oracle against the installed Jev and real HTTP/DB."""

import asyncio
import json

import pytest
from aiohttp import web
from sqlalchemy import select

from app.llm import LLM, LLMProvider
from app.llm.contracts import DecisionInferenceRequest
from app.llm.decision_contracts import ChoiceQuestion
from app.llm.facade import run_decision
from app.llm.models import LLMCall, LLMProviderPermit
from core.util import get_encryption_service
from tests.conftest import responses_sse  # noqa: F401


MODEL = "typesafe/jev-1.13"
RESOLVED = "typesafe/jev-1.13-synthetic"
PROMPT = "The synthetic orchard has one apple and two pears."
INSTRUCTIONS = "Choose one allowed option without taking an action."
KEY = "synthetic-jev-decision-key"


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", [
    "probabilities", "optional_id", "invalid_distribution", "access", "budget", "unavailable",
    "fallback_rejected", "fallback_invalid", "fallback_access",
])
async def test_openrouter_decision_owner_preserves_wire_and_paid_receipt(inference_db, unused_tcp_port, responses_sse, outcome):
    db = inference_db
    provider = (await db.scalars(select(LLMProvider).where(LLMProvider.catalog_code == "openrouter"))).one()
    model = (await db.scalars(select(LLM).where(LLM.llm_name == MODEL, LLM.llm_provider_id == provider.id))).one()
    fallback = (await db.scalars(select(LLM).where(
        LLM.llm_name == "deepseek/deepseek-v4.1-flash-1017", LLM.llm_provider_id == provider.id,
    ))).one()
    assert model.primary_capability == "decision" and "decision" in model.service_capabilities
    provider.is_active = True
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/api/v1"
    provider.api_key = get_encryption_service().encrypt(KEY)
    await db.commit()
    query = DecisionInferenceRequest(
        llm_id=model.id, prompt=PROMPT, system_prompt=INSTRUCTIONS, purpose="lab.mechanism_run",
        parameters={"temperature": 0.0, "max_tokens": 256}, count_tokens_before_request=False,
        request_limit=2 if outcome.startswith("fallback_") else 1, allow_text_fallback=True, fallback_llm_id=fallback.id,
        questions={"fruit": ChoiceQuestion(instructions="Choose the reported fruit.",
                                            criteria={"apple": "Apple", "pear": "Pear"})},
    )
    expected_body = {
        "model": MODEL, "state": f"{INSTRUCTIONS}\n\n{PROMPT}",
        "questions": {"fruit": {"type": "choice", "instructions": "Choose the reported fruit.",
                                "criteria": {"apple": "Apple", "pear": "Pear"}}},
    }
    seen = []

    async def upstream(request):
        body = await request.json()
        seen.append((request.path, request.headers["Authorization"], body))
        if request.path == "/api/v1/responses":
            terminal = {
                "id": "synthetic-jev-fallback", "object": "response", "model": fallback.llm_name, "status": "completed",
                "output": [{"id": "synthetic-jev-output", "call_id": "synthetic-jev-tool", "type": "function_call",
                            "name": "final_result", "arguments": '{"selections":{"fruit":"apple"}}', "status": "completed"}],
                "usage": {"input_tokens": 10, "output_tokens": 2, "total_tokens": 12, "cost": .000011},
            }
            return web.Response(text=responses_sse(terminal), content_type="text/event-stream")
        denied = {"access": 403, "budget": 402, "unavailable": 503,
                  "fallback_rejected": 503, "fallback_access": 403}.get(outcome)
        if denied:
            return web.json_response({"error": {"message": "Synthetic provider refusal"}}, status=denied)
        answer = {"choice": "pear"}
        response = {"model": RESOLVED, "answers": {"fruit": answer},
                    "usage": {"input_tokens": 42, "output_tokens": 3, "cost": .000023}}
        if outcome != "optional_id":
            response["id"] = "decision-synthetic-orchard"
            answer["confidence"] = .75
            answer["probabilities"] = {"apple": .20 if outcome in {"invalid_distribution", "fallback_invalid"} else .25,
                                       "pear": .75}
        return web.json_response(response)

    server = web.Application()
    server.router.add_post("/{path:.*}", upstream)
    runner = web.AppRunner(server)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        expected_error = {
            "access": "refused access", "fallback_access": "refused access", "budget": "budget is exhausted",
            "unavailable": "HTTP 503", "invalid_distribution": "probability distribution",
        }.get(outcome)
        async with asyncio.timeout(12):
            if expected_error:
                with pytest.raises(RuntimeError, match=expected_error):
                    await run_decision(query)
            else:
                result = await run_decision(query)
        did_fallback = outcome in {"fallback_rejected", "fallback_invalid"}
        assert seen[:1] == [("/api/alpha/decisions", f"Bearer {KEY}", expected_body)]
        assert len(seen) == 1 + did_fallback
        call = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == model.id))).one()
        assert call.provider_code == "openrouter" and call.requested_model == MODEL and not call.stream
        assert call.status == ("failed" if expected_error or did_fallback else "completed")
        assert await db.get(LLMProviderPermit, call.id) is None
        assert call.request_messages == [
            {"role": "system", "content": INSTRUCTIONS}, {"role": "user", "content": PROMPT},
        ]
        if outcome in {"access", "budget", "unavailable", "fallback_rejected", "fallback_access"}:
            assert call.inference_cost == 0 and not call.response_text
        else:
            assert call.effective_model == RESOLVED
            assert (call.input_tokens, call.output_tokens, call.total_tokens) == (42, 3, 45)
            assert call.inference_cost == pytest.approx(.000023)
            assert call.upstream_request_id == (None if outcome == "optional_id" else "decision-synthetic-orchard")
            assert json.loads(call.response_text)["answers"]["fruit"]["choice"] == "pear"
        if did_fallback:
            path, auth, body = seen[1]
            assert path == "/api/v1/responses" and auth == f"Bearer {KEY}"
            assert body["model"] == fallback.llm_name
            assert not ({"reasoning", "previous_response_id"} & body.keys())
            expected_prefix = PROMPT + "\n\nSelect exactly one criterion for each question. Return selections.\n"
            assert body["input"][0] == {"role": "system", "content": INSTRUCTIONS}
            fallback_prompt = body["input"][1]["content"]
            assert body["input"][1]["role"] == "user" and fallback_prompt.startswith(expected_prefix)
            assert json.loads(fallback_prompt.removeprefix(expected_prefix)) == expected_body["questions"]
            assert body["tool_choice"] == {"type": "function", "name": "final_result"}
            assert body["tools"] == [{
                "type": "function", "name": "final_result", "strict": False,
                "parameters": {
                    "title": "DecisionSelection", "type": "object", "additionalProperties": False,
                    "properties": {"selections": {
                        "title": "Selections", "type": "object", "additionalProperties": {"type": "string"},
                    }},
                    "required": ["selections"],
                },
            }]
            assert (body["stream"], body["store"], body["parallel_tool_calls"]) == (True, False, False)
            assert (body["temperature"], body["max_output_tokens"]) == (0.0, 256)
            output = result.output.model_dump(mode="json")
            assert output["source"] == "text" and output["model"] == fallback.llm_name
            assert output["answers"]["fruit"]["choice"] == "apple"
            assert output["answers"]["fruit"]["confidence"] is None
            assert output["answers"]["fruit"]["probabilities"] is None
            assert output["fallback_reason"] == (
                "Decision provider returned HTTP 503." if outcome == "fallback_rejected"
                else "Invalid decision probability distribution."
            )
            text_call = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == fallback.id))).one()
            assert text_call.status == "completed" and text_call.inference_cost == pytest.approx(.000011)
            assert result.cost == pytest.approx(call.cost + text_call.cost)
        elif not expected_error:
            output = result.output.model_dump(mode="json")
            assert output["source"] == "specialized" and output["model"] == RESOLVED
            assert output["schema_version"] == "galaris.decision-result/v1" and output["fallback_reason"] is None
            assert output["answers"]["fruit"]["confidence"] == (None if outcome == "optional_id" else .75)
            assert output["answers"]["fruit"]["probabilities"] == (
                None if outcome == "optional_id" else {"apple": .25, "pear": .75}
            )
    finally:
        await runner.cleanup()
