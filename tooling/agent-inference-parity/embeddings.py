"""Compare named-profile embeddings through the public HTTP endpoint."""

import base64
import math
import struct
from dataclasses import dataclass
from uuid import UUID

import asyncpg
import httpx


OPERATION = "/v1/embeddings"
PATH = "/api/profile/openai/embeddings"
INPUT_RATE = 1000


@dataclass(frozen=True)
class Provider:
    code: str
    provider_type: str
    base_path: str
    inputs: tuple[str, ...]
    vectors: tuple[tuple[float, ...], ...]
    dimensions: int | None
    usage: dict
    cost: float

    @property
    def profile(self) -> str:
        return f"parity-{self.code}"

    @property
    def selector(self) -> str:
        return f"{self.profile}/embedding/default"

    @property
    def model(self) -> str:
        return f"synthetic/{self.code}"

    def wire(self) -> dict:
        payload: dict[str, object] = {"model": self.model, "input": list(self.inputs)}
        if self.dimensions is not None:
            payload["dimensions"] = self.dimensions
        return payload


OPENAI = Provider(
    "embedding-openai", "openai_compatible", "/v1", ("Synthèse café", "Synthetic cedar"),
    ((-0.125, 1.25, 4.0), (0.25, -2.0, 0.5)), 3,
    {"prompt_tokens": 8, "total_tokens": 9, "cost": 0.027, "fixture_units": 2}, 0.027,
)
OLLAMA = Provider(
    "embedding-ollama", "ollama", "", ("Synthetic spruce",), ((1.0, -0.5),), None,
    {"prompt_tokens": 8, "total_tokens": 8}, 8 * INPUT_RATE / 1_000_000,
)
PROVIDERS = {provider.code: provider for provider in (OPENAI, OLLAMA)}
CASES = ((OPENAI, "float"), (OPENAI, "base64"), (OLLAMA, "base64"))


async def seed(db: asyncpg.Connection, base: str, encrypted_key: str) -> None:
    for provider in PROVIDERS.values():
        provider_id = await db.fetchval(
            """INSERT INTO llm_providers(name,provider_type,base_url,api_key)
               VALUES($1,$2,$3,$4) RETURNING id""",
            provider.profile, provider.provider_type, f"{base}/{provider.code}{provider.base_path}", encrypted_key,
        )
        model_id = await db.fetchval(
            """INSERT INTO llms(llm_provider_id,llm_name,code,label,primary_capability,
                                service_capabilities,cost_per_input_token,cost_per_output_token,
                                pricing_auto_update,created_at,updated_at)
               VALUES($1,$2,$3,$3,'embedding','["embedding"]',$4,0,false,now(),now()) RETURNING id""",
            provider_id, provider.model, provider.profile, INPUT_RATE,
        )
        await db.execute(
            """INSERT INTO llm_profiles(code,label,vector_llm_id,created_at,updated_at)
               VALUES($1,$1,$2,now(),now())""",
            provider.profile, model_id,
        )


def provider_reply(name: str) -> dict:
    provider = PROVIDERS[name]
    reply = {"model": provider.model + "-effective", "usage": provider.usage}
    if provider == OLLAMA:
        return {**reply, "embedding": provider.vectors[0]}
    indexed = [{"index": index, "embedding": vector} for index, vector in enumerate(provider.vectors)]
    return {**reply, "data": list(reversed(indexed))}


def exercise(client: httpx.Client, denied_token: str) -> list[tuple[UUID, dict]]:
    results = []
    for provider, encoding in CASES:
        texts = [f"  {text}\n" for text in provider.inputs]
        body: dict[str, object] = {
            "model": provider.selector, "input": texts[0] if provider == OLLAMA else texts,
            "encoding_format": encoding, "user": "synthetic-client-label",
        }
        if provider.dimensions is not None:
            body["dimensions"] = provider.dimensions
        response = client.post(PATH, json=body)
        assert response.status_code == 200, (provider.code, encoding, response.status_code, response.text)
        expected = []
        for index, vector in enumerate(provider.vectors):
            embedding = list(vector) if encoding == "float" else base64.b64encode(
                struct.pack(f"<{len(vector)}f", *vector)
            ).decode("ascii")
            expected.append({"index": index, "object": "embedding", "embedding": embedding})
        result = response.json()
        assert result == {"object": "list", "model": provider.selector, "usage": provider.usage,
                          "data": expected}, (provider.code, encoding, result)
        results.append((UUID(response.headers["X-Galaris-LLM-Call-Id"]), result))

    valid = {"model": OPENAI.selector, "input": "Synthetic rejected request"}
    forbidden = client.post(PATH, json=valid, headers={"Authorization": f"Bearer {denied_token}"})
    assert forbidden.status_code == 403, (forbidden.status_code, forbidden.text)
    too_wide = client.post(PATH, json={**valid, "dimensions": 16001})
    assert too_wide.status_code == 422, (too_wide.status_code, too_wide.text)
    return results


async def verify_journal(db: asyncpg.Connection, results: list[tuple[UUID, dict]]) -> list[dict]:
    rows = await db.fetch(
        """SELECT c.id,c.purpose,c.inference_attempt_id,c.agent_run_id,c.status,c.stream,
                  c.requested_model,c.effective_model,c.input_tokens,c.output_tokens,c.total_tokens,
                  c.cost,c.cost_estimated,u.email AS requester
           FROM llm_calls c LEFT JOIN users u ON u.id=c.requester_user_id
           WHERE c.requested_model=ANY($1::text[])""",
        [provider.selector for provider in PROVIDERS.values()],
    )
    actual = {row["id"]: dict(row) for row in rows}
    assert len(actual) == len(results) == len(CASES), actual
    comparable = []
    for (provider, _), (call_id, _) in zip(CASES, results, strict=True):
        row = actual[call_id]
        row.pop("id")
        cost = row.pop("cost")
        assert math.isclose(cost, provider.cost, abs_tol=1e-10), (provider.code, cost, provider.cost)
        assert row == {
            "purpose": "profile.embedding", "inference_attempt_id": None, "agent_run_id": None,
            "status": "completed", "stream": False, "requested_model": provider.selector,
            "effective_model": provider.model + "-effective", "input_tokens": provider.usage["prompt_tokens"],
            "output_tokens": 0, "total_tokens": provider.usage["total_tokens"],
            "cost_estimated": "cost" not in provider.usage, "requester": "requester@inference-parity.invalid",
        }, row
        comparable.append(row)
    return comparable


def verify_wire(captures: list[dict], runtimes: list[str]) -> None:
    assert len(captures) == len(runtimes) * len(CASES), captures
    for runtime in runtimes:
        assert [record for record in captures if record["runtime"] == runtime] == [
            {"runtime": runtime, "embedding": provider.code, "operation": OPERATION,
             "authorized": True, "request": provider.wire()}
            for provider, _ in CASES
        ], captures
