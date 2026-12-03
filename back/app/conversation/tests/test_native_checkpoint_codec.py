"""Round checkpoints retain their durable wire format and lease guarantees."""

import asyncio
import hashlib
import json
from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest
from cryptography.fernet import Fernet
from sqlalchemy import select

from app.agent import AgentRunCheckpoint
from app.conversation import checkpoint_journal
from app.conversation.checkpoint_journal import (
    RoundCheckpointWriter, checkpoint_waits_for_authorization, read_checkpoint_payload,
    start_checkpoint_writer, stop_checkpoint_writer,
)
from app.conversation.contracts import ConversationLeaseLostError
from app.conversation.models import ConversationRound
from app.conversation.tests.test_service import _scope
from core.native_runtime import RuntimeFeature, runtime_binary
from core.util import EncryptionService, get_encryption_service


@pytest.mark.parametrize("configured", ["derived", "base64"])
def test_rust_reads_legacy_and_delta_checkpoints_without_rewriting(monkeypatch, configured):
    from core.util import encryption

    feature = RuntimeFeature.CONVERSATION_CHECKPOINT_CODEC
    assert runtime_binary(feature) is not None

    generated = Fernet.generate_key()
    # Python accepted whitespace in configured Base64 keys before the migration.
    master = ("synthetic historical encryption passphrase" if configured == "derived"
              else f" {generated[:10].decode()}\n{generated[10:].decode()} ")
    monkeypatch.setattr(encryption.settings, "ENCRYPTION_MASTER_KEY", master)
    monkeypatch.setattr(EncryptionService, "_instance", None)
    cipher = EncryptionService()
    media_uri = f"internal://synthetic-room/{uuid4()}"
    tool_call_id = "reused-provider-call"
    run_id = str(uuid4())

    def timestamp(number):
        return datetime(2026, 1, 1, 0, 0, number, tzinfo=timezone.utc)

    def response_ref(number):
        return json.dumps([run_id, timestamp(number).isoformat(), f"resp-{number}"])

    def provider_response(number):
        return {
            "kind": "response", "provider_name": "openai", "run_id": run_id,
            "provider_response_id": f"resp-{number}",
            "timestamp": timestamp(number).isoformat().replace("+00:00", "Z"),
            "parts": [
                {"part_kind": "thinking", "id": f"rs-{number}", "signature": f"opaque-été-{number}",
                 "content": "", "provider_details": {"encrypted_content": f"private-{number}"}},
                {"part_kind": "tool-call", "tool_name": "synthetic_tool", "tool_call_id": tool_call_id,
                 "id": f"fc-{number}", "args": json.dumps({"number": number})},
            ],
        }

    receipt = {"tool_call_id": tool_call_id, "response_ref": response_ref(1), "operation_id": str(uuid4()),
               "status": "completed", "result": {"external_sequence": 2**71 + 1}}
    pending = {"tool_call_id": tool_call_id, "response_ref": response_ref(2), "operation_id": str(uuid4()),
               "status": "waiting_for_authorization", "authorization_request_id": str(uuid4())}
    prefix = [
        {"kind": "request", "parts": [{"part_kind": "user-prompt", "content": [
            {"kind": "image-url", "url": media_uri, "media_type": "image/png"},
        ]}]},
        provider_response(1),
        {"kind": "request", "parts": [{"part_kind": "tool-return", "tool_name": "synthetic_tool",
                                        "tool_call_id": tool_call_id, "content": receipt["result"]}]},
    ]
    checkpoint = {"driver_code": "internal", "runtime_run_id": run_id, "status": "running", "data": {
        "version": 5, "message_history": [*prefix, {"kind": "response", "parts": [
            {"part_kind": "text", "content": "old"},
        ]}], "effects": [receipt],
    }}
    # Stored checkpoints do not expire. Their execution leases do.
    old_token = Fernet(cipher.native_key()).encrypt_at_time(json.dumps(checkpoint).encode(), 1).decode()
    assert read_checkpoint_payload(old_token) == checkpoint
    assert not checkpoint_waits_for_authorization(old_token)

    appended = provider_response(2)
    delta = {"parent": hashlib.sha256(old_token.encode()).hexdigest(),
             "prefixes": {"message_history": len(prefix), "effects": 1},
             "checkpoint": {**checkpoint, "status": "waiting_for_authorization", "data": {
                 "version": 5, "message_history": [appended], "effects": [pending],
             }}}
    delta_token = cipher.encrypt(json.dumps(delta))
    stored = f"{old_token}\n{delta_token}"
    assert checkpoint_waits_for_authorization(stored)
    restored = read_checkpoint_payload(stored)
    assert restored == {**checkpoint, "status": "waiting_for_authorization", "data": {
        "version": 5, "message_history": [*prefix, appended], "effects": [receipt, pending],
    }}
    assert type(restored["data"]["effects"][0]["result"]["external_sequence"]) is int

    # A rollback to a binary without the Rust codec reads the exact same ciphertext.
    with monkeypatch.context() as legacy:
        legacy.setattr(checkpoint_journal, "runtime_binary", lambda _feature: None)
        assert read_checkpoint_payload(stored) == restored
        assert checkpoint_waits_for_authorization(stored)

    with pytest.raises(ValueError, match="chain mismatch"):
        read_checkpoint_payload(f"{cipher.encrypt(json.dumps(checkpoint))}\n{delta_token}")
    with pytest.raises(ValueError, match="authentication"):
        checkpoint_waits_for_authorization(f"{old_token}\n{delta_token[1:]}")
    with pytest.raises(ValueError, match="checkpoint prefix"):
        bad = {**delta, "prefixes": {"message_history": len(prefix) + 2}}
        read_checkpoint_payload(f"{old_token}\n{cipher.encrypt(json.dumps(bad))}")


@pytest.mark.asyncio
async def test_round_writes_checkpoint_chain_under_its_lease(inference_db, monkeypatch):
    assert runtime_binary(RuntimeFeature.CONVERSATION_CHECKPOINT_WRITE) is not None
    db = inference_db
    _, _, room = await _scope(db)
    lease = uuid4()
    now = datetime.now(timezone.utc)
    expiry = now + timedelta(minutes=5)
    round_ = ConversationRound(room_id=room.id, driver_code="internal", status="RUNNING",
                               lease_token=lease, lease_expires_at=expiry)
    db.add(round_)
    await db.commit()
    writer = RoundCheckpointWriter(round_.id, lease)
    competing_writer = RoundCheckpointWriter(round_.id, lease)
    cipher = get_encryption_service()

    def checkpoint(*items):
        return AgentRunCheckpoint(
            driver_code="internal", runtime_run_id=str(round_.id), status="running",
            data={"message_history": list(items), "effects": [{"receipt": "synthetic"}]},
        )

    def fallback(*_args):
        pytest.fail("The native checkpoint must not call the Python encoder")

    monkeypatch.setattr(checkpoint_journal, "_encode", fallback)
    start_checkpoint_writer()
    try:
        # A concurrent physical inference can hold the foreign key lock
        # while it is waiting for its durable checkpoint.
        await db.execute(select(ConversationRound.id).where(ConversationRound.id == round_.id)
                         .with_for_update(read=True, key_share=True))
        await asyncio.wait_for(writer.save(checkpoint({"exact": True})), 5)
        await db.commit()
        await writer.save(checkpoint({"exact": True}, {"step": "second"}))
        await db.refresh(round_)
        head, tail = round_.encrypted_checkpoint.splitlines()
        delta = json.loads(cipher.decrypt(tail))
        assert delta["parent"] == hashlib.sha256(head.encode()).hexdigest()
        assert delta["prefixes"] == {"message_history": 1, "effects": 1}
        assert delta["checkpoint"]["data"]["message_history"] == [{"step": "second"}]
        assert read_checkpoint_payload(round_.encrypted_checkpoint)["data"] == checkpoint(
            {"exact": True}, {"step": "second"},
        ).data
        await db.commit()

        # A second writer on the same lease replaced the exact parent. The
        # original writer must store a full checkpoint, not a corrupt delta.
        await competing_writer.save(checkpoint({"step": "competing"}))
        final = checkpoint({"exact": True}, {"step": "second"}, {"step": "third"})
        await writer.save(final)
        await db.refresh(round_)
        stored = round_.encrypted_checkpoint
        assert "\n" not in stored
        assert json.loads(cipher.decrypt(stored))["data"] == final.data
        await db.commit()

        for token, deadline, state in ((uuid4(), expiry, "RUNNING"),
                                       (lease, now - timedelta(seconds=1), "RUNNING"),
                                       (lease, expiry, "SUCCEEDED")):
            round_.lease_token, round_.lease_expires_at, round_.status = token, deadline, state
            await db.commit()
            with pytest.raises(ConversationLeaseLostError):
                await writer.save(checkpoint({"late": "must not overwrite"}))
            await db.refresh(round_)
            assert round_.encrypted_checkpoint == stored
            await db.commit()
    finally:
        await stop_checkpoint_writer()


@pytest.mark.asyncio
async def test_round_cancellation_waits_for_committed_checkpoint_ack(inference_db, monkeypatch):
    db = inference_db
    _, _, room = await _scope(db)
    lease = uuid4()
    round_ = ConversationRound(
        room_id=room.id, driver_code="internal", status="RUNNING", lease_token=lease,
        lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5),
    )
    db.add(round_)
    await db.commit()
    writer = RoundCheckpointWriter(round_.id, lease)
    committed = asyncio.Event()
    deliver_ack = asyncio.Event()
    write_native = checkpoint_journal._write_native

    async def hold_ack(*args, **kwargs):
        reply = await write_native(*args, **kwargs)
        committed.set()
        await deliver_ack.wait()
        return reply

    monkeypatch.setattr(checkpoint_journal, "_write_native", hold_ack)
    first = AgentRunCheckpoint(driver_code="internal", runtime_run_id=str(round_.id), status="running",
                               data={"message_history": [{"step": 1}]})
    save = asyncio.create_task(writer.save(first))
    try:
        await asyncio.wait_for(committed.wait(), 10)
        save.cancel()
        await asyncio.sleep(0)
        save.cancel()
        await asyncio.sleep(0)
        assert not save.done()
    finally:
        deliver_ack.set()
        await asyncio.gather(save, return_exceptions=True)
    assert save.cancelled()

    second = AgentRunCheckpoint(driver_code="internal", runtime_run_id=str(round_.id), status="interrupted",
                                data={"message_history": [{"step": 1}, {"step": 2}]})
    await writer.save(second)
    await db.refresh(round_)
    assert len(round_.encrypted_checkpoint.splitlines()) == 2
    assert read_checkpoint_payload(round_.encrypted_checkpoint)["data"] == second.data
