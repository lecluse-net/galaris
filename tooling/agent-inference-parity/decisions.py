"""Synthetic named-profile decisions over the existing public endpoint."""

import json
import math
from dataclasses import dataclass

import asyncpg
import httpx


NATIVE_LEG = "decision"
TEXT_LEG = "decision-text"
ENDPOINTS = {NATIVE_LEG: "api/alpha/decisions", TEXT_LEG: "v1/chat/completions"}
NATIVE_MODEL = "synthetic/decision"
TEXT_MODEL = "gpt-4.1"
SYSTEM = "Synthetic profile decision instructions."
QUESTIONS = {
    "route": {
        "type": "choice",
        "instructions": "Select an available route.",
        "criteria": {"go": "Proceed", "wait": "Hold"},
    },
}
INVALID_CHOICE = "UNKNOWN_SYNTHETIC_OPTION"
TEXT_USAGE = (12, 3, 0.018)


@dataclass(frozen=True)
class Case:
    prompt: str
    upstream_status: int
    source: str | None = None
    provider_model: str = NATIVE_MODEL
    receipt: str | None = None
    native_usage: tuple[int, int, float] = (0, 0, 0.0)
    profile: str = "parity-decision"


CASES = (
    Case("Select a route with native confidence.", 200, "specialized",
         "synthetic/decision-effective", "synthetic-native-receipt", (8, 2, 0.02)),
    Case("Select a route when the decision endpoint is unavailable.", 503, "text"),
    Case("Select a route after an unrecognized decision.", 200, "text",
         "synthetic/rejected-effective", "synthetic-rejected-receipt", (11, 4, 0.027)),
    Case("Select a route when provider credit is exhausted.", 402),
    Case("Select a route while text fallback is disabled.", 503, profile="parity-decision-disabled"),
)


async def seed(db: asyncpg.Connection, base: str, encrypted_key: str) -> None:
    native_url = f"{base}/{NATIVE_LEG}/api/v1"
    provider_id = await db.fetchval(
        """UPDATE llm_providers SET base_url=$1, api_key=$2, is_active=true
           WHERE catalog_code='openrouter' AND deleted_at IS NULL RETURNING id""",
        native_url, encrypted_key,
    )
    if provider_id is None:
        provider_id = await db.fetchval(
            """INSERT INTO llm_providers(name,catalog_code,base_url,api_key)
               VALUES('Synthetic decision provider','openrouter',$1,$2) RETURNING id""",
            native_url, encrypted_key,
        )
    native_id = await db.fetchval(
        """INSERT INTO llms(llm_provider_id, llm_name, code, label, primary_capability,
                            service_capabilities, input_text, output_text, pricing_auto_update,
                            created_at, updated_at)
           VALUES($1,$2,'synthetic-parity-decision','Synthetic closed choice','decision',
                  '["decision"]',true,false,false,now(),now()) RETURNING id""",
        provider_id, NATIVE_MODEL,
    )
    text_provider_id = await db.fetchval(
        """INSERT INTO llm_providers(name,base_url,api_key)
           VALUES('Synthetic decision fallback',$1,$2) RETURNING id""",
        f"{base}/{TEXT_LEG}/v1", encrypted_key,
    )
    text_id = await db.fetchval(
        """INSERT INTO llms(llm_provider_id,llm_name,code,label,cost_per_input_token,
                            cost_per_output_token,pricing_auto_update,created_at,updated_at)
           VALUES($1,$2,'synthetic-parity-decision-text','Synthetic decision fallback',
                  1000,2000,false,now(),now()) RETURNING id""",
        text_provider_id, TEXT_MODEL,
    )
    for profile, policy in (("parity-decision", "text_on_failure"), ("parity-decision-disabled", "disabled")):
        await db.execute(
            """INSERT INTO llm_profiles(code,label,decision_llm_id,text_standard_llm_id,
                                        decision_fallback_policy,created_at,updated_at)
               VALUES($1,$1,$2,$3,$4,now(),now())""",
            profile, native_id, text_id, policy,
        )


def provider_reply(leg: str, body: dict) -> tuple[Case, int, str, bytes]:
    if leg == NATIVE_LEG:
        system, prompt = body["state"].split("\n\n", 1)
        assert system == SYSTEM and body["model"] == NATIVE_MODEL
        assert body["questions"] == QUESTIONS
        case = next(case for case in CASES if case.prompt == prompt)
        if case.upstream_status != 200:
            return case, case.upstream_status, "application/json", b"{}"
        input_tokens, output_tokens, cost = case.native_usage
        answer = {"type": "choice", "choice": INVALID_CHOICE}
        if case.source == "specialized":
            answer = {"type": "choice", "choice": "go", "confidence": 0.8,
                      "probabilities": {"go": 0.8, "wait": 0.2}}
        return case, 200, "application/json", json.dumps({
            "id": case.receipt, "model": case.provider_model, "answers": {"route": answer},
            "usage": {"input_tokens": input_tokens, "output_tokens": output_tokens, "cost": cost},
        }).encode()

    prompt, guide = body["messages"][-1]["content"].split("\n\n", 1)
    case = next(case for case in CASES if case.prompt == prompt)
    assert case.source == "text", case
    assert "Select exactly one criterion for each question." in guide
    assert json.loads(guide.split("\n", 1)[1]) == QUESTIONS
    assert body["model"] == TEXT_MODEL and body["stream"] is True and body["temperature"] == 0.0
    assert body["tools"][0]["function"]["name"] == "final_result"
    metadata = {"id": "chatcmpl-parity-decision", "object": "chat.completion.chunk", "created": 1, "model": TEXT_MODEL}
    tool_call = {"index": 0, "id": "call_parity_decision", "type": "function",
                 "function": {"name": "final_result", "arguments": json.dumps({"selections": {"route": "wait"}})}}
    chunk = {**metadata, "choices": [{
        "index": 0, "finish_reason": None, "delta": {"role": "assistant", "tool_calls": [tool_call]},
    }]}
    finish = {**metadata, "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}
    input_tokens, output_tokens, _ = TEXT_USAGE
    usage = {**metadata, "choices": [], "usage": {
        "prompt_tokens": input_tokens, "completion_tokens": output_tokens,
        "total_tokens": input_tokens + output_tokens,
    }}
    stream = "".join(f"data: {json.dumps(event)}\n\n" for event in (chunk, finish, usage)) + "data: [DONE]\n\n"
    return case, 200, "text/event-stream", stream.encode()


def exercise(client: httpx.Client) -> dict[str, dict]:
    results = {}
    for case in CASES:
        response = client.post("/api/profile/decisions", json={
            "model": f"{case.profile}/decision/default", "prompt": case.prompt,
            "system_prompt": SYSTEM, "questions": QUESTIONS,
        })
        expected_status = 200 if case.source is not None else 502
        assert response.status_code == expected_status, (case.prompt, response.status_code, response.text)
        if case.source is None:
            detail = ("Decision provider budget is exhausted." if case.upstream_status == 402
                      else f"Decision provider returned HTTP {case.upstream_status}.")
            assert response.json()["detail"] == detail, (case, response.text)
            continue
        result = response.json()
        assert result["schema_version"] == "galaris.decision-result/v1"
        assert set(result["answers"]) == {"route"}
        assert result["source"] == case.source
        answer = result["answers"]["route"]
        if case.source == "specialized":
            assert result["model"] == case.provider_model and result["fallback_reason"] is None
            assert answer == {"type": "choice", "choice": "go", "confidence": 0.8,
                              "probabilities": {"go": 0.8, "wait": 0.2}}
        else:
            assert result["model"] == TEXT_MODEL and result["fallback_reason"]
            if case.upstream_status == 503:
                assert "503" in result["fallback_reason"]
            assert answer == {"type": "choice", "choice": "wait", "confidence": None, "probabilities": None}
        results[case.prompt] = result
    return results


async def verify_journal(db: asyncpg.Connection, results: dict[str, dict], *, rust: bool) -> None:
    rows = await db.fetch(
        """SELECT i.request->>'prompt' AS prompt, a.id AS attempt_id, i.status AS operation_status,
                  a.result, c.stream, c.effective_model, c.upstream_request_id, c.cost, c.cost_estimated,
                  c.status, c.input_tokens, c.output_tokens
           FROM llm_inferences i JOIN llm_inference_attempts a ON a.inference_id=i.id
           JOIN llm_calls c ON c.inference_attempt_id=a.id
           WHERE i.request->>'purpose'='profile.decision'
           ORDER BY c.started_at,c.id"""
    )
    assert len(rows) == len(CASES) + len([case for case in CASES if case.source == "text"]), rows
    for case in CASES:
        calls = [row for row in rows if row["prompt"] == case.prompt]
        native, *fallback = calls
        assert len(fallback) == (case.source == "text"), (case, calls)
        assert native["stream"] is False
        assert native["effective_model"] == case.provider_model
        assert native["upstream_request_id"] == case.receipt
        assert native["status"] == ("completed" if case.source == "specialized" else "failed")
        input_tokens, output_tokens, cost = case.native_usage
        assert (native["input_tokens"], native["output_tokens"]) == (input_tokens, output_tokens)
        assert math.isclose(native["cost"], cost, abs_tol=1e-10)
        if case.receipt is not None:
            assert not native["cost_estimated"]
        if fallback:
            [text] = fallback
            assert text["attempt_id"] == native["attempt_id"]
            assert text["stream"] and text["effective_model"] == TEXT_MODEL and text["status"] == "completed"
            text_input, text_output, text_cost = TEXT_USAGE
            assert (text["input_tokens"], text["output_tokens"]) == (text_input, text_output)
            assert math.isclose(text["cost"], text_cost, abs_tol=1e-10)
            input_tokens += text_input
            output_tokens += text_output
            cost += text_cost
        terminal = json.loads(native["result"])
        assert native["operation_status"] == ("completed" if case.source is not None else "failed")
        assert terminal["success"] is (case.source is not None)
        assert math.isclose(terminal["cost"], cost, abs_tol=1e-10)
        assert terminal["structured_output"] == results.get(case.prompt)
        assert INVALID_CHOICE not in native["result"]
        if rust and case.upstream_status == 402:
            assert terminal["metadata"]["decision_upstream_status"] == 402
        if case.source is not None:
            assert terminal["usage"]["input_tokens"] == input_tokens
            assert terminal["usage"]["output_tokens"] == output_tokens
            assert terminal["usage"]["requests"] == len(calls)


def verify_wire(captures: list[dict], runtimes: list[str]) -> None:
    for runtime in runtimes:
        observed = [(record["decision"], record["leg"], record["operation"], record["model"])
                    for record in captures if record["runtime"] == runtime]
        expected = []
        for case in CASES:
            expected.append((case.prompt, NATIVE_LEG, ENDPOINTS[NATIVE_LEG], NATIVE_MODEL))
            if case.source == "text":
                expected.append((case.prompt, TEXT_LEG, ENDPOINTS[TEXT_LEG], TEXT_MODEL))
        assert observed == expected, (runtime, observed)
