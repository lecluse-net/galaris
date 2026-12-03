"""Compatibility does not reinterpret submitted or explicitly replayed attempts."""

from pathlib import Path
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest

from app.llm import LLM, LLMProvider, llm_service, resource_discovery, rust_chat, rust_structured_provider, rust_text
from app.llm.contracts import (
    InferenceAttempt, InferenceRead, StructuredInferenceRequest, StructuredOutputSpec, TextInferenceRequest,
)
from app.llm.inference_compatibility import execution_request, worker_execution_request
from app.llm.model_usages import DISPATCHER
from app.llm.provider_facade import ProviderResponsesPolicy
from app.llm.wire_profile import WireModelProfile
from core import native_runtime


@pytest.mark.parametrize("history", ["unsent", "sent", "resumed", "replay", "different-owner"])
@pytest.mark.parametrize("kind", ["process", "text"])
def test_historical_output_requires_an_unsent_initial_owned_attempt(monkeypatch, history, kind):
    monkeypatch.setattr(rust_structured_provider, "generic_output_available", lambda _request: True)
    monkeypatch.setattr(rust_text, "text_wire_available", lambda _parameters: True)
    if kind == "text":
        request = TextInferenceRequest(llm_id=1, purpose="synthetic", prompt="Synthetic text.")
        flag = "rust_text_wire"
    else:
        request = StructuredInferenceRequest(
            llm_id=1, purpose="process.exec", prompt="Synthetic decision.", process_run_id=uuid4(),
            correlation_ref=f"process-attempt:{uuid4()}", profile_fallback_resolved=True,
            output=StructuredOutputSpec(contract="galaris.process.binary-answer/v1", json_schema={"type": "object"}),
        )
        flag = "rust_generic_output"
    attempt = InferenceAttempt(
        id=uuid4(), status="running", number=2 if history == "resumed" else 1,
        call_ids=[uuid4()] if history == "sent" else [],
    )
    snapshot = InferenceRead(
        id=uuid4(), request=request, status="running", attempts=[attempt],
        replay_of_id=uuid4() if history == "replay" else None,
    )
    if history == "resumed":
        snapshot.attempts.insert(0, InferenceAttempt(id=uuid4(), status="interrupted", number=1, call_ids=[uuid4()]))
    owner = uuid4() if history == "different-owner" else attempt.id

    projected = execution_request(snapshot, owner)

    assert not getattr(request, flag)
    expected = request.model_copy(update={flag: history == "unsent"})
    assert projected == expected
    assert snapshot.request == request and not getattr(snapshot.request, flag)


@pytest.mark.asyncio
@pytest.mark.parametrize("history", ["sent", "resumed", "replay", "different-owner", "queued"])
async def test_historical_provider_options_do_not_replace_existing_submission(history, monkeypatch):
    resolve_model = AsyncMock(side_effect=AssertionError("An existing submission needs no routing lookup."))
    monkeypatch.setattr(llm_service, "get_llm", resolve_model)
    request = TextInferenceRequest(
        llm_id=1, purpose="synthetic.summary", prompt="Summarize the synthetic note.",
        parameters={"openai_truncation": "auto"}, profile_fallback_resolved=True,
    )
    attempt = InferenceAttempt(
        id=uuid4(), status="queued" if history == "queued" else "running",
        number=2 if history == "resumed" else 1, call_ids=[uuid4()] if history == "sent" else [],
    )
    snapshot = InferenceRead(
        id=uuid4(), request=request, status="running", attempts=[attempt],
        replay_of_id=uuid4() if history == "replay" else None,
    )
    if history == "resumed":
        snapshot.attempts.insert(0, InferenceAttempt(id=uuid4(), status="interrupted", number=1, call_ids=[uuid4()]))
    owner = uuid4() if history == "different-owner" else attempt.id

    assert await worker_execution_request(snapshot, owner) == request
    resolve_model.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize(("catalog", "history"), [
    (provider, history)
    for provider in ("gemini", "openrouter", "openai-api")
    for history in ("unsent", "sent", "resumed", "replay", "different-owner", "other-provider", "backup")
] + [("openrouter", history) for history in ("stored-responses", "reasoning-ids", "protocol-fallback")]
  + [("openai-api", history) for history in ("stored-responses", "protocol-fallback", "other-model",
                                             "reasoning-effort", "reasoning-profile", "other-origin", "older-binary")])
async def test_historical_dispatch_does_not_change_submitted_or_unqualified_work(monkeypatch, catalog, history):
    monkeypatch.setattr(rust_structured_provider, "generic_output_available", lambda _request: True)
    monkeypatch.setattr(rust_chat, "supports_rust_protocol_transport", lambda _model: True)
    official = catalog == "openai-api" and history != "other-origin"
    provider = LLMProvider(catalog_code="anthropic-api" if history == "other-provider" else catalog,
                           provider_type="openai_compatible",
                           base_url="https://api.openai.com/v1" if official else "https://inference.example/v1")
    name = ("gpt-5.4" if history == "other-model" else "gpt-4o-mini") if catalog == "openai-api" else "deepseek/deepseek-chat"
    lookup = AsyncMock(return_value=LLM(id=1, provider=provider, llm_name=name))
    monkeypatch.setattr(llm_service, "get_llm", lookup)
    policy_changed = history in {"stored-responses", "reasoning-ids", "protocol-fallback"}
    if policy_changed or catalog == "openai-api":
        monkeypatch.setattr(resource_discovery, "responses_policy_for_model", lambda _model: ProviderResponsesPolicy(
            store=history == "stored-responses", send_reasoning_ids=catalog == "openai-api" or history == "reasoning-ids",
            chat_fallback_statuses=frozenset({404}) if history == "protocol-fallback" else frozenset(),
            native_model_profile=lambda _name: WireModelProfile(supports_reasoning=history == "reasoning-profile"),
        ))
    monkeypatch.setattr(native_runtime, "runtime_binary", lambda _feature: None if history == "older-binary" else Path("/qualified"))
    request = StructuredInferenceRequest(
        llm_id=1, purpose="agent.dispatch", prompt="Synthetic reply decision.", agent_id=10,
        agent_run_id=uuid4(), conversation_round_id=uuid4(), model_field=DISPATCHER,
        output=StructuredOutputSpec(contract="galaris.dispatcher.conversation/v2", mode="prompted",
                                   json_schema={"type": "object"}),
        profile_fallback_resolved=True, profile_fallback_llm_id=2 if history == "backup" else None,
        output_retries=0, request_limit=3, reasoning_effort="low" if history == "reasoning-effort" else None,
    )
    attempt = InferenceAttempt(
        id=uuid4(), status="running", number=2 if history == "resumed" else 1,
        call_ids=[uuid4()] if history == "sent" else [],
    )
    snapshot = InferenceRead(
        id=uuid4(), request=request, status="running", attempts=[attempt],
        replay_of_id=uuid4() if history == "replay" else None,
    )
    if history == "resumed":
        snapshot.attempts.insert(0, InferenceAttempt(id=uuid4(), status="interrupted", number=1, call_ids=[uuid4()]))
    owner = uuid4() if history == "different-owner" else attempt.id

    projected = await worker_execution_request(snapshot, owner)

    assert projected == request.model_copy(update={"rust_generic_output": history == "unsent"})
    assert not snapshot.request.rust_generic_output
    if history not in {"sent", "resumed", "replay", "different-owner", "backup"}:
        lookup.assert_awaited_once_with(1)
    else:
        lookup.assert_not_awaited()
