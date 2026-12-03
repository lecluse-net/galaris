"""Verify committed allowance ownership and debits on the native PostgreSQL path."""

import asyncio
from dataclasses import replace
from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest

from app.agent.contracts import ResolvedModel
from app.chat.tests.test_native_facade import _scope
from app.conversation import native_turn_admission, service
from app.conversation.contracts import ConversationLeaseLostError
from app.conversation.models import ConversationRound, ConversationRoundAttempt, DeepSession, DeepSubmission
from app.messenger import Message, create_internal_room
from core.params import runtime_settings


MODEL = ResolvedModel(1, "synthetic-model", "provider/synthetic", "Synthetic", "standard")


def _forbid_legacy(*_args, **_kwargs):
    pytest.fail("The native Conversation allowance used the contextual writer.")


@pytest.mark.asyncio
async def test_round_keeps_original_limits_and_serializes_its_last_debit(inference_db, monkeypatch):
    db = inference_db
    agent, owner, _ = await _scope(db)
    await db.commit()
    room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id)
    assert room is not None
    round_id, lease, claim = uuid4(), uuid4(), uuid4()
    now = datetime.now(timezone.utc)
    round_ = ConversationRound(id=round_id, room_id=room.id, status="RUNNING", driver_code="internal",
                               lease_token=lease, lease_expires_at=now + timedelta(minutes=5), attempt_count=3)
    db.add(round_)
    await db.flush()
    current = ConversationRoundAttempt(id=claim, round_id=round_id, attempt_number=3, worker_id="synthetic",
                                       status="CLAIMED", lease_token=lease)
    db.add_all([
        ConversationRoundAttempt(
            round_id=round_id, attempt_number=number, worker_id="synthetic", status="EXPIRED",
            finished_at=now, lease_token=uuid4(), inference_admission={
                "model_id": 1, "model_code": MODEL.code, "reasoning_effort": None, "request_limit": requests,
                "tool_call_limit": tools, "tool_calls_used": used,
            },
        )
        for number, requests, tools, used in [(1, 6, 8, 0), (2, 9, 4, 1)]
    ] + [current])
    await db.commit()
    monkeypatch.setattr(service, "_admit_round_legacy", _forbid_legacy)
    monkeypatch.setattr(runtime_settings, "TASK_AGENT_MAX_REQUESTS", 31)
    monkeypatch.setattr(runtime_settings, "TASK_AGENT_MAX_TOOL_CALLS", 32)

    admission = await service.admit_round_inference(round_id, lease_token=lease, driver_code="internal", model=MODEL)
    assert (admission.attempt_id, admission.request_limit, admission.tool_call_limit) == (claim, 6, 4)
    assert admission.reserve_tool is not None
    await db.refresh(current)
    assert current.inference_admission is not None and current.inference_admission["tool_calls_used"] == 1
    with pytest.raises(PermissionError, match="different admitted model"):
        await service.admit_round_inference(
            round_id, lease_token=lease, driver_code="internal", model=replace(MODEL, code="different"),
        )

    assert await admission.reserve_tool(2) is True
    debits = await asyncio.gather(admission.reserve_tool(0), admission.reserve_tool(0))
    assert sorted(debits) == [False, True]
    round_.lease_expires_at = now - timedelta(seconds=1)
    await db.commit()
    with pytest.raises(PermissionError, match="no longer active"):
        await admission.reserve_tool(0)
    with pytest.raises(ConversationLeaseLostError):
        await service.admit_round_inference(round_id, lease_token=lease, driver_code="internal", model=MODEL)
    await db.refresh(current)
    assert current.inference_admission == {
        "model_id": 1, "model_code": MODEL.code, "reasoning_effort": None, "request_limit": 6,
        "tool_call_limit": 4, "tool_calls_used": 4,
    }


@pytest.mark.asyncio
async def test_deep_revocation_and_lease_rotation_preserve_the_durable_budget(inference_db):
    db = inference_db
    agent, owner, _ = await _scope(db)
    await db.commit()
    room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id)
    assert room is not None
    session_id, submission_id, first_lease, next_lease = (uuid4() for _ in range(4))
    message = Message(connection_id=room.connection_id, platform="internal", direction="inbound",
                      remote_message_id="deep-native-allowance", messenger_room_id=room.id, requester_user_id=owner.id)
    session = DeepSession(id=session_id, room_id=room.id, requester_user_id=owner.id, agent_id=agent.id,
                          driver_code="claude_embedded", target={})
    db.add_all([message, session])
    await db.flush()
    submission = DeepSubmission(id=submission_id, session_id=session_id, message_id=message.id, state="running",
                                lease_token=first_lease, lease_until=datetime.now(timezone.utc) + timedelta(minutes=5))
    db.add(submission)
    await db.commit()
    allowed = True

    async def authorize(proof: native_turn_admission.DeepAccess) -> None:
        assert (proof.room, proof.requester, proof.driver) == (room.id, owner.id, "claude_embedded")
        if not allowed:
            raise PermissionError("Synthetic room authorization revoked.")

    first = await native_turn_admission.admit_deep(
        submission_id, first_lease, session_id, agent.id, MODEL, 5, 2, authorize,
    )
    assert first.reserve_tool is not None
    assert await first.reserve_tool(0) is True
    allowed = False
    with pytest.raises(PermissionError, match="authorization revoked"):
        await first.reserve_tool(0)

    submission.lease_token = next_lease
    await db.commit()
    allowed = True
    with pytest.raises(PermissionError, match="no longer active"):
        await first.reserve_tool(0)
    next_ = await native_turn_admission.admit_deep(
        submission_id, next_lease, session_id, agent.id, MODEL, 20, 20, authorize,
    )
    assert (next_.attempt_id, next_.request_limit, next_.tool_call_limit) == (next_lease, 5, 2)
    assert next_.reserve_tool is not None
    assert await next_.reserve_tool(0) is True
    assert await next_.reserve_tool(0) is False
    await db.refresh(submission)
    assert submission.inference_admission is not None
    assert submission.inference_admission["tool_calls_used"] == 2
    assert submission.inference_admission["claim"] == str(next_lease)
