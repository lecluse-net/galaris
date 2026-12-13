from __future__ import annotations

import pytest

from app.dream.mechanisms import work_memory
from app.dream.mechanisms import voice_memory
from app.work.models import Work, WorkStatus


def test_work_memory_prompt_binds_durable_facts_to_exact_human_contact() -> None:
    work = Work(
        label="Message Matrix de Alice",
        objective="Je préfère les comptes rendus mensuels.",
        status=WorkStatus.SUCCESS,
        agent_id=7,
        message_platform="matrix",
        data={
            "sender.user_id": "@alice:example.org",
            "sender.display_name": "Alice Martin",
            "sender_is_ai": False,
        },
    )

    prompt = work_memory._work_prompt(work)  # pyright: ignore[reportPrivateUsage]
    query = work_memory._novelty_query(work)  # pyright: ignore[reportPrivateUsage]

    assert "Current human contact (exact identity)" in prompt
    assert "messaging_id: matrix" in prompt
    assert "user_id: @alice:example.org" in prompt
    assert "display_name: Alice Martin" in prompt
    assert query.startswith(
        "messaging_id: matrix\nuser_id: @alice:example.org"
    )


def test_work_memory_prompt_does_not_attribute_ai_sender_as_human() -> None:
    work = Work(
        label="Peer message",
        objective="Continue the delegated work.",
        status=WorkStatus.SUCCESS,
        agent_id=7,
        message_platform="matrix",
        data={
            "sender.user_id": "@agent:example.org",
            "sender.display_name": "Peer agent",
            "sender_is_ai": True,
        },
    )

    prompt = work_memory._work_prompt(work)  # pyright: ignore[reportPrivateUsage]

    assert "Current human contact" not in prompt


@pytest.mark.asyncio
async def test_capture_setting_disables_work_and_voice_extraction(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(
        work_memory.runtime_settings,
        "MEMORY_CAPTURE_ENABLED",
        False,
    )

    assert not await work_memory.work_memory_mechanism.is_available()
    assert not await voice_memory.voice_memory_mechanism.is_available()
