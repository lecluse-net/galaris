"""Verify ownership after lock contention and cancellation before execution."""

import asyncio
from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest
from sqlalchemy import text

from app.agent import AgentRunCheckpoint
from app.agent.models import Agent
from app.chat.tests.test_native_facade import _scope as chat_scope
from app.connection.models import Connection, ConnectionParam
from app.connection.connection_service import find_agents_by_param
from app.conversation import deep, native_scheduler, service
from app.conversation.models import DeepSession, DeepSubmission
from app.conversation.tests.test_service import _message, _scope
from app.messenger import Message, create_internal_room
from app.services import ServiceModel
from core.database import get_db_session
from core.params import Param, Params
from core.util import get_encryption_service


@pytest.mark.asyncio
async def test_round_heartbeat_waiting_for_a_lock_cannot_renew_after_expiry(inference_db):
    db = inference_db
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "Synthetic lease contention")
    assert await service.admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await service.claim_next_round("synthetic-worker")
    assert round_ is not None and round_.lease_token is not None
    expiry = await db.scalar(text(
        "UPDATE public.conversation_rounds SET lease_expires_at = clock_timestamp() + interval '3 seconds' "
        "WHERE id = :id RETURNING lease_expires_at",
    ), {"id": round_.id})
    await db.commit()

    heartbeat = None
    try:
        async with get_db_session() as holder:
            await holder.execute(text("SELECT id FROM public.conversation_rounds WHERE id = :id FOR UPDATE"),
                                 {"id": round_.id})
            heartbeat = asyncio.create_task(native_scheduler.renew(round_.id, round_.lease_token, 45))
            async with asyncio.timeout(2.5):
                while True:
                    await db.execute(text("SELECT pg_stat_clear_snapshot()"))
                    waiting = await db.scalar(text(
                        "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname = current_database() "
                        "AND application_name = 'galaris-conversation-scheduler' AND wait_event_type = 'Lock')",
                    ))
                    if waiting:
                        break
                    await asyncio.sleep(0.01)
            # The worker is blocked before the original lease expires. Releasing
            # the row lock after expiry must not make its old lease live again.
            await holder.execute(text("SELECT pg_sleep_until(CAST(:expiry AS timestamptz))"), {"expiry": expiry})
        assert await heartbeat == "lost"
    finally:
        if heartbeat is not None and not heartbeat.done():
            heartbeat.cancel()
            await asyncio.gather(heartbeat, return_exceptions=True)
    await db.refresh(round_)
    assert round_.lease_expires_at == expiry


@pytest.mark.asyncio
@pytest.mark.parametrize("waiting", [False, True])
async def test_response_only_after_expiry_requires_a_fully_safe_checkpoint(inference_db, monkeypatch, waiting):
    db = inference_db
    agent, connection, room = await _scope(db)
    message = await _message(db, connection, room, 1, "Synthetic request interrupted by the user")
    assert await service.admit_message(message, agent_id=agent.id, connection_id=connection.id)
    round_ = await service.claim_next_round("synthetic-worker")
    assert round_ is not None and round_.lease_token is not None
    turn = await service.build_turn(round_.id, lease_token=round_.lease_token)
    assert turn.save_checkpoint is not None
    effects = [{
        "status": "started", "tool_name": "console_exec", "effect_policy": "non_idempotent",
        "operation_id": str(uuid4()), "recovery_scope": "synthetic",
    }] if waiting else []
    await turn.save_checkpoint(AgentRunCheckpoint(
        driver_code="internal", runtime_run_id=str(round_.id),
        status="waiting_for_authorization" if waiting else "running",
        data={"version": 5, "effects": effects, "resume_safe": not waiting, "resume_reconcilable": waiting},
    ))
    await db.refresh(round_)
    round_.control_action = "respond"
    round_.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()

    def forbid_python(*_args):
        pytest.fail("The expired response command used the Python checkpoint callback.")

    monkeypatch.setattr(native_scheduler, "_fact", forbid_python)
    assert await service.claim_next_round("synthetic-recovery") is None
    await db.refresh(round_)
    assert round_.control_action is None and round_.lease_token is None
    assert (round_.status, round_.response_only) == (("PAUSED", False) if waiting else ("FROZEN", True))
    if waiting:
        assert round_.last_error == "The saved execution cannot safely resume; verify the previous tool effects first."


@pytest.mark.asyncio
@pytest.mark.parametrize(("scope", "installed_assistant", "active", "allowed"), [
    ("all", False, True, True),
    ("none", False, True, False),
    ("all", True, True, False),
    ("all", False, False, False),
])
async def test_claim_resolves_unlinked_peer_in_exact_service_before_contact(inference_db, monkeypatch,
                                                                      scope, installed_assistant, active, allowed):
    db = inference_db
    recipient, destination, room = await _scope(db)
    peer = Agent(user_id=recipient.user_id, title_id=recipient.title_id, first_name="Synthetic", last_name="Peer",
                 code=f"synthetic-peer-{uuid4().hex}")
    db.add(peer)
    await db.flush()
    source = Connection(agent_id=peer.id, service_id=destination.service_id, active=active)
    db.add(source)
    await db.flush()
    message = await _message(db, destination, room, 1, "Synthetic peer input")
    db.add_all([
        ConnectionParam(connection_id=source.id, param_name="user_id", param_value=message.user_id),
        ConnectionParam(connection_id=source.id, param_name="services.management_scope", param_value=scope),
    ])
    if installed_assistant:
        identity = await db.get(Param, Params.GALARIS_AGENT_ID)
        if identity is None:
            db.add(Param(name=Params.GALARIS_AGENT_ID, value=str(peer.id)))
        else:
            identity.value = str(peer.id)
    assert await service.admit_message(message, agent_id=recipient.id, connection_id=destination.id,
                                       contact_permission_key="synthetic-contact-proof-required")

    def forbid_python(*_args):
        pytest.fail("The canonical peer directory delegated the scheduler claim to Python.")

    monkeypatch.setattr(native_scheduler, "_fact", forbid_python)
    claimed = await service.claim_next_round("synthetic-worker")
    assert (claimed is not None) is allowed


@pytest.mark.asyncio
@pytest.mark.parametrize(("scenario", "allowed"), [
    ("inherited", True), ("encrypted", True), ("blank_local", True),
    ("override", False), ("ambiguous", False), ("forced", False),
    ("forced_mismatch", False), ("undeclared", True),
])
async def test_claim_resolves_inherited_identity_without_a_python_callback(inference_db, monkeypatch, scenario, allowed):
    db = inference_db
    recipient, destination, room = await _scope(db)
    peer = Agent(user_id=recipient.user_id, title_id=recipient.title_id, first_name="Synthetic", last_name="Inherited",
                 code=f"synthetic-inherited-{uuid4().hex[:12]}")
    tool = await db.get(ServiceModel, destination.service_id)
    message = await _message(db, destination, room, 1, "Synthetic inherited sender")
    key = "synthetic_provider_identity"
    identity = message.user_id
    assert tool is not None and identity
    tool.messenger_config = {"service": "telegram", "param_map": {"user_id": key}}
    tool.connection_schema = {"params": {key: {"type": "password" if scenario == "encrypted" else "string",
                                                "required": False}}} if scenario != "undeclared" else {}
    value = "another-account" if scenario in {"forced_mismatch", "undeclared"} else identity
    if scenario == "encrypted":
        value = get_encryption_service().encrypt(value)
    tool.global_params = {key: {"value": value, "forced": scenario in {"forced", "forced_mismatch", "undeclared"}}}
    db.add(peer)
    await db.flush()
    source = Connection(agent_id=peer.id, service_id=destination.service_id, active=True)
    db.add(source)
    await db.flush()
    db.add(ConnectionParam(connection_id=source.id, param_name="services.management_scope", param_value="all"))
    if scenario != "ambiguous":
        db.add(ConnectionParam(connection_id=destination.id, param_name=key, param_value="destination-local"))
    if scenario in {"blank_local", "override", "forced", "forced_mismatch", "undeclared"}:
        db.add(ConnectionParam(connection_id=source.id, param_name=key, param_value={
            "blank_local": "", "override": "source-local", "forced": "source-local",
            "forced_mismatch": identity, "undeclared": identity,
        }[scenario]))
    await db.flush()
    # Compare against the Service/Connection contract while it is still the
    # Python reference, then forbid the compatibility path on the real claim.
    matches = set(await find_agents_by_param(destination.service_id, key, identity))
    assert (matches == {peer.id}) is allowed
    assert await service.admit_message(message, agent_id=recipient.id, connection_id=destination.id,
                                       contact_permission_key="synthetic-inherited-contact")

    def forbid_python(*_args):
        pytest.fail("The native identity resolver delegated an inherited parameter.")

    monkeypatch.setattr(native_scheduler, "_fact", forbid_python)
    claimed = await service.claim_next_round("synthetic-worker")
    assert (claimed is not None) is allowed


@pytest.mark.asyncio
async def test_deep_returns_unstarted_work_only_for_its_committed_owner(inference_db):
    db = inference_db
    agent, owner, _ = await chat_scope(db)
    await db.commit()
    room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id)
    assert room is not None
    message = Message(connection_id=room.connection_id, platform="internal", direction="inbound",
                      remote_message_id=f"unstarted-{uuid4()}", messenger_room_id=room.id, requester_user_id=owner.id)
    session = DeepSession(room_id=room.id, requester_user_id=owner.id, agent_id=agent.id,
                          driver_code="claude_embedded", target={})
    db.add_all([message, session])
    await db.flush()
    submission = DeepSubmission(message_id=message.id, session_id=session.id, state="queued")
    db.add(submission)
    await db.commit()

    observed: list[native_scheduler.Recovery] = []

    async def notify(recovery: native_scheduler.Recovery) -> None:
        observed.append(recovery)

    first = await deep._claim()
    assert first is not None and (first.submission, first.room) == (submission.id, room.id)
    await native_scheduler.return_deep(native_scheduler.Claim(id=first.submission, lease=first.lease), notify)
    assert [item.state for item in observed] == ["queued"]
    second = await deep._claim()
    assert second is not None and second.submission == first.submission and second.lease != first.lease
    await native_scheduler.return_deep(native_scheduler.Claim(id=first.submission, lease=first.lease), notify)
    # A worker scheduled before the first release may finally start after a
    # second worker has the same submission. It cannot adopt the new lease.
    await deep._run(*first)
    assert await deep._heartbeat(second.submission, second.lease) == "running"
    assert [item.state for item in observed] == ["queued"]

    await db.refresh(submission)
    submission.stop_requested = True
    await db.commit()
    assert await deep._heartbeat(second.submission, second.lease) == "stop"
    await native_scheduler.return_deep(native_scheduler.Claim(id=second.submission, lease=second.lease), notify)
    assert [item.state for item in observed] == ["queued", "interrupted"]
    assert await deep._claim() is None
    await db.refresh(submission)
    assert (submission.state, submission.lease_token) == ("interrupted", None)
