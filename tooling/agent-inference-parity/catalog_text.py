"""Physical text requests for the remaining provider catalogs, over loopback."""

from dataclasses import dataclass
from urllib.parse import urlsplit

import asyncpg


@dataclass(frozen=True)
class Case:
    model: str
    base_path: str = "/v1"
    responses: bool = False
    effort: str | None = None
    wire_effort: str | None = None
    store: bool | None = None
    bearer: bool = True

    @property
    def operation(self) -> str:
        resource = "responses" if self.responses else "chat/completions"
        return f"{self.base_path}/{resource}"


# OpenAI API and Anthropic have dedicated cases in the same suite. Managed
# Codex pins its OAuth endpoint and is exercised against a fixture in Rust.
CASES = {
    "cerebras": Case("llama-3.1-8b"),
    "cohere": Case("command-a-03-2025", base_path="/compatibility/v1"),
    "deepseek": Case("deepseek-v4-pro", responses=True, effort="none", wire_effort="none"),
    "fireworks": Case("accounts/fireworks/models/gpt-oss-120b", "/inference/v1", responses=True,
                      effort="xhigh", wire_effort="max", store=False),
    "gemini": Case("gemini-2.5-flash", "/v1beta/openai", effort="high", wire_effort="high"),
    "groq": Case("openai/gpt-oss-20b", "/openai/v1", responses=True, effort="xhigh", wire_effort="high"),
    "huggingface": Case("openai/gpt-oss-120b:groq", responses=True, effort="max", wire_effort="max"),
    "mammouth": Case("deepseek-v4-pro", responses=True, store=False),
    "mistral": Case("mistral-small-latest"),
    "nvidia": Case("meta/llama-3.3-70b-instruct", responses=True),
    "ollama": Case("qwen3:8b", bearer=False),
    "openrouter": Case("openai/gpt-4.1", "/api/v1", responses=True, store=False),
    "perplexity": Case("sonar", responses=True),
    "together": Case("meta-llama/Llama-3.3-70B-Instruct-Turbo"),
    "xai": Case("grok-4.6", responses=True, store=False),
}


def slug(name: str) -> str:
    return f"catalog-{name}"


def verify_registry() -> None:
    from app.llm.provider_catalog import PROVIDER_CATALOG
    from modules import load_llm_provider_modules

    load_llm_provider_modules()
    profiles = {profile.code: profile for profile in PROVIDER_CATALOG if "chat" in profile.capabilities}
    covered_elsewhere = {"anthropic-api", "openai-api", "openai-codex"}
    fixture_catalogs = {name for name, case in CASES.items() if case.bearer}
    assert set(profiles) == fixture_catalogs | covered_elsewhere, (sorted(profiles), sorted(fixture_catalogs))
    for name in fixture_catalogs:
        case, profile = CASES[name], profiles[name]
        assert case.base_path == urlsplit(profile.base_url).path.rstrip("/"), (name, case.base_path, profile.base_url)
        assert case.responses is profile.supports_responses, name


async def seed(db: asyncpg.Connection, url: str, encrypted_key: str, input_rate: int, output_rate: int) -> None:
    verify_registry()
    for name, case in CASES.items():
        provider_type = "openai_compatible" if case.bearer else "ollama"
        catalog = name if case.bearer else None
        base_url = f"{url}/{slug(name)}{case.base_path}"
        key = encrypted_key if case.bearer else None
        if name == "openrouter":
            # The specialized decision fixture already configured this unique catalog row.
            provider = await db.fetchval(
                "SELECT id FROM llm_providers WHERE catalog_code = 'openrouter' AND deleted_at IS NULL"
            )
            assert provider is not None
        else:
            provider = await db.fetchval(
                """UPDATE llm_providers SET base_url = $1, api_key = $2, is_active = true
                   WHERE catalog_code = $3 AND deleted_at IS NULL RETURNING id""",
                base_url, key, catalog,
            )
        if provider is None:
            provider = await db.fetchval(
                """INSERT INTO llm_providers (name, provider_type, catalog_code, base_url, api_key)
                   VALUES ($1, $2, $3, $4, $5) RETURNING id""",
                f"Synthetic parity {name}", provider_type, catalog, base_url, key,
            )
        await db.execute(
            """INSERT INTO llms (
                   llm_provider_id, llm_name, code, label,
                   cost_per_input_token, cost_per_output_token, pricing_auto_update,
                   created_at, updated_at
               ) VALUES ($1, $2, $3, $4, $5, $6, false, now(), now())""",
            provider, case.model, f"synthetic-parity-{slug(name)}", f"Synthetic parity {name}",
            input_rate, output_rate,
        )


def responses_events(model: str, fragments: tuple[str, ...], input_tokens: int, output_tokens: int) -> list[dict]:
    part = {"type": "output_text", "text": "".join(fragments), "annotations": []}
    item = {"type": "message", "id": "msg_synthetic", "role": "assistant", "status": "completed", "content": [part]}
    response = {
        "id": "resp_synthetic", "object": "response", "model": model, "created_at": 1,
        "status": "completed", "output": [item],
        "usage": {"input_tokens": input_tokens, "output_tokens": output_tokens,
                  "total_tokens": input_tokens + output_tokens,
                  "input_tokens_details": {"cached_tokens": 0}, "output_tokens_details": {"reasoning_tokens": 0}},
    }
    address = {"item_id": item["id"], "output_index": 0, "content_index": 0}
    events = [
        {"type": "response.created", "response": {**response, "status": "in_progress", "output": [], "usage": None}},
        {"type": "response.output_item.added", "output_index": 0,
         "item": {**item, "status": "in_progress", "content": []}},
        {"type": "response.content_part.added", **address, "part": {**part, "text": ""}},
        *({"type": "response.output_text.delta", **address, "delta": fragment} for fragment in fragments),
        {"type": "response.output_text.done", **address, "text": part["text"]},
        {"type": "response.content_part.done", **address, "part": part},
        {"type": "response.output_item.done", "output_index": 0, "item": item},
        {"type": "response.completed", "response": response},
    ]
    return [{**event, "sequence_number": index} for index, event in enumerate(events)]


def capture_request(body: dict) -> dict:
    raw_messages = body.get("input", body.get("messages", []))
    messages = []
    if body.get("instructions"):
        messages.append(["system", body["instructions"]])
    if isinstance(raw_messages, str):
        raw_messages = [{"role": "user", "content": raw_messages}]
    for message in raw_messages:
        content = message.get("content")
        if isinstance(content, list):
            content = "".join(part["text"] for part in content if part.get("type") in ("text", "input_text"))
        role = "system" if message.get("role") == "developer" else message.get("role")
        messages.append([role, content])
    reasoning = body.get("reasoning") or {}
    return {
        "model": body.get("model"), "messages": messages, "stream": body.get("stream"),
        "temperature": body.get("temperature"),
        "max_tokens": body.get("max_output_tokens", body.get("max_completion_tokens", body.get("max_tokens"))),
        "chat_effort": body.get("reasoning_effort"), "responses_effort": reasoning.get("effort"),
        "store": body.get("store"),
    }


def verify_wire(captures: list[dict], runtimes: list[str], *, system_prompt: str, prompt: str,
                max_tokens: int) -> list[tuple[str, str]]:
    failures = []
    for runtime in runtimes:
        for name, case in CASES.items():
            calls = [record for record in captures if record["runtime"] == runtime and record["catalog_text"] == name]
            if len(calls) != 1:
                failures.append((runtime, f"{name}: expected exactly one physical call, received {calls}"))
                continue
            [call] = calls
            expected = {
                "model": case.model, "messages": [["system", system_prompt], ["user", prompt]],
                "stream": True, "temperature": 0.2, "max_tokens": max_tokens,
                "chat_effort": None if case.responses else case.wire_effort,
                "responses_effort": case.wire_effort if case.responses else None,
            }
            if case.store is not None:
                expected["store"] = case.store
            actual = {field: call["request"].get(field) for field in expected}
            if call["operation"] != case.operation or not call["authorized"] or actual != expected:
                failures.append((runtime, f"{name}: expected {case.operation} with valid auth and {expected}, received {call}"))
    return failures
