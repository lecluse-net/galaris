from uuid import uuid4

import pytest
from sqlalchemy import UniqueConstraint

from app.agent import (
    AgentRunEnvelopeV1,
    AgentRunIdentityV1,
    AgentRunLimitsV1,
    ResolvedExecutionTarget,
)
from app.harnesses.models import AgentHarness, Harness
from app.harnesses import service
from app.harnesses.openai_client import _messages, normalize_base_url
from app.harnesses.openai_provider import provider


def test_catalogue_is_reusable_and_runtime_is_unique_per_agent() -> None:
    constraints = {
        constraint.name
        for constraint in AgentHarness.__table__.constraints
        if isinstance(constraint, UniqueConstraint)
    }

    assert "agent_id" not in Harness.__table__.columns
    assert "uq_agent_harnesses_agent_id" in constraints
    assert "deployment_mode" not in Harness.__table__.columns
    assert "installation_mode" not in Harness.__table__.columns
    harness_checks = {constraint.name for constraint in Harness.__table__.constraints}
    assignment_checks = {
        constraint.name for constraint in AgentHarness.__table__.constraints
    }
    assert "ck_harnesses_openai_messages_only" in harness_checks
    assert "ck_agent_harnesses_selection_kind" in assignment_checks


def test_internal_harness_is_not_a_persisted_provider() -> None:
    assert provider.containerized is False
    assert provider.driver_code == "openai_messages"
    assert provider.max_parallel_work_items == 1
    assert "execute" in provider.capabilities()


def test_internal_harness_has_no_parallel_work_limit() -> None:
    assert service.internal_read(7).max_parallel_work_items is None


def test_openai_base_url_is_normalized_without_credentials() -> None:
    assert normalize_base_url(" https://harness.example.test/v1/ ") == (
        "https://harness.example.test/v1"
    )
    with pytest.raises(ValueError, match="credentials"):
        normalize_base_url("https://user:secret@harness.example.test/v1")


def test_envelope_projection_is_deterministic_and_keeps_resources_as_uris() -> None:
    envelope = AgentRunEnvelopeV1(
        identity=AgentRunIdentityV1(run_id=uuid4()),
        target=ResolvedExecutionTarget(
            provider_code="openai_messages",
            target_ref=f"harness:{uuid4()}",
            metadata={"model": "harness-model"},
        ),
        agent_id=7,
        agent_code="alice",
        effort="standard",
        objective="Finish the current work",
        model_id=3,
        model_code="fallback-model",
        model_name="fallback-model",
        system_instructions="Follow Galaris policy.",
        shared_context="Memory brief.",
        conversation_history=(
            {"role": "user", "content": "Earlier request"},
            {"role": "assistant", "content": "Earlier answer"},
        ),
        resource_uris=("galaris://work/123",),
        limits=AgentRunLimitsV1(),
    )

    assert _messages(envelope) == [
        {
            "role": "system",
            "content": (
                "Follow Galaris policy.\n\nMemory brief.\n\n"
                "Canonical resources:\n- galaris://work/123"
            ),
        },
        {"role": "user", "content": "Earlier request"},
        {"role": "assistant", "content": "Earlier answer"},
        {"role": "user", "content": "Finish the current work"},
    ]
