"""Verify the transcript summary's tool-free contract on both native wires."""

import builtins
import json

import pytest
from sqlalchemy import select

from app.agent.models import Agent, Title
from app.audio.summary_service import SummaryPrompts, TranscriptSegment, summarize_segment
from app.llm.contracts import ProtocolInferenceRequest
from app.llm.facade import read_inference
from app.llm.models import LLMCall, LLMInference
from app.llm.purposes import LLMCallPurpose
from core.user.models import User
from tests.test_inference_lifecycle import runtime as runtime


@pytest.mark.asyncio
@pytest.mark.parametrize("protocol", ["chat", "responses"])
async def test_transcript_summary_needs_no_output_tool_or_sdk(runtime, monkeypatch, protocol):
    db, llm, requests, mode = runtime
    if protocol == "responses":
        llm.provider.base_url = "https://api.openai.com/v1"
    owner = User(email="transcript-summary@example.test", hashed_password="unused")
    title = Title(label="Synthetic transcript reviewer", gender="m")
    db.add_all([owner, title])
    await db.flush()
    agent = Agent(
        user_id=owner.id, title_id=title.id, code="transcript-summary",
        first_name="Synthetic", last_name="Reviewer",
    )
    db.add(agent)
    await db.commit()
    mode["concurrent"] = True

    import_module = builtins.__import__

    def require_native_imports(name, *args, **kwargs):
        if name.split(".", 1)[0] == "pydantic_ai" or name.endswith("legacy_inference"):
            pytest.fail(f"A native transcript summary imported {name}")
        return import_module(name, *args, **kwargs)

    with monkeypatch.context() as native:
        native.setattr(builtins, "__import__", require_native_imports)
        summary = await summarize_segment(
            TranscriptSegment(1, 0, 60, "Synthetic transcript: the team approved the schedule."),
            llm=llm, language="fr", task_id=None, agent_id=agent.id,
            prompts=SummaryPrompts(segment_system_prompt="Summarize the facts without adding details."),
        )

    assert summary == "Bonjour !"
    [body] = requests
    assert not body.get("tools") and "tool_choice" not in body
    messages = body["messages" if protocol == "chat" else "input"]
    assert "the team approved the schedule" in json.dumps(messages)
    [key] = list(await db.scalars(select(LLMInference.id)))
    snapshot = await read_inference(key)
    assert snapshot.status == "completed" and isinstance(snapshot.request, ProtocolInferenceRequest)
    assert snapshot.request.protocol == protocol
    [call] = list(await db.scalars(select(LLMCall)))
    assert call.purpose == LLMCallPurpose.AUDIO_SEGMENT_SUMMARY
    assert call.agent_id == agent.id
    assert call.id in snapshot.attempts[0].call_ids
