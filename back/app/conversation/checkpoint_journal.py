"""Encrypted Chat and Deep checkpoints, including bounded Chat delta chains."""

import asyncio
import hashlib
import json
from dataclasses import replace
from pathlib import Path
from typing import Any, Literal, cast
from uuid import UUID

from pydantic import BaseModel
from sqlalchemy import func, update

from app.agent.contracts import AgentRunCheckpoint, CheckpointIndex
from app.services.facade import canonical_authorization_snapshot
from core.database import NativePostgresCommand, NativePostgresError, committed_native_write, get_db_session
from core.native_runtime import NativeProcess, RuntimeFeature, run_core_rule, runtime_binary
from core.util import get_encryption_service
from .contracts import ConversationLeaseLostError
from .models import ConversationRound


_MAX_DELTAS = 31
_CODEC = RuntimeFeature.CONVERSATION_CHECKPOINT_CODEC
_WRITE = RuntimeFeature.CONVERSATION_CHECKPOINT_WRITE
_INSPECT_DEEP = RuntimeFeature.HARNESS_CHECKPOINT_POLICY
_MAX_STORED_BYTES = (1 << 30) - 1


def _codec(
    stored: str, operation: Literal["replay", "waits", "seal", "inspect_deep"],
    *, deep_owner: dict[str, str] | None = None,
) -> object:
    raw = stored.encode()
    feature = _INSPECT_DEEP if operation == "inspect_deep" else _WRITE if operation == "seal" else _CODEC
    request: dict[str, object] = {"key": get_encryption_service().native_key(), "size": len(raw), "operation": operation}
    if deep_owner is not None:
        request["deep_owner"] = deep_owner
    result: dict[str, Any] = json.loads(run_core_rule(
        "conversation-checkpoint-read", request, binary_inputs=(raw,), feature=feature,
        max_attachment_bytes=_MAX_STORED_BYTES,
    ))
    if "error" in result:
        raise ValueError(str(result["error"]))
    return result.get("value")


def inspect_deep_checkpoint(stored: str, driver: str, submission: UUID, session: UUID) -> dict[str, Any]:
    """Return a bound verdict, or a decoded envelope for a legacy driver."""
    if runtime_binary(_INSPECT_DEEP) is None:
        return {"legacy": read_checkpoint_payload(stored)}
    value = _codec(stored, "inspect_deep", deep_owner={
        "driver": driver, "submission": str(submission), "session": str(session),
    })
    if not isinstance(value, dict):
        raise ValueError("Invalid Deep checkpoint verdict.")
    return cast(dict[str, Any], value)


def checkpoint_waits_for_authorization(stored: str) -> bool:
    """Read the latest encrypted snapshot or delta without rebuilding the checkpoint."""
    latest_record = stored.rsplit("\n", 1)[-1]
    if runtime_binary(_CODEC) is not None:
        result = _codec(latest_record, "waits")
        if not isinstance(result, bool):
            raise ValueError("Invalid conversation checkpoint status.")
        return result
    latest = json.loads(get_encryption_service().decrypt(latest_record))
    return latest.get("checkpoint", latest).get("status") == "waiting_for_authorization"


def read_checkpoint_payload(stored: str) -> dict[str, Any]:
    if runtime_binary(_CODEC) is not None:
        value = _codec(stored, "replay")
        if not isinstance(value, dict):
            raise ValueError("Invalid conversation checkpoint document.")
        return cast(dict[str, Any], value)
    cipher = get_encryption_service()
    records = stored.split("\n")
    if len(records) > _MAX_DELTAS + 1:
        raise ValueError("Invalid conversation checkpoint chain length.")
    previous = records[0]
    payload = json.loads(cipher.decrypt(previous))
    for record in records[1:]:
        delta = json.loads(cipher.decrypt(record))
        if delta["parent"] != hashlib.sha256(previous.encode()).hexdigest():
            raise ValueError("Conversation checkpoint chain mismatch.")
        next_payload = delta["checkpoint"]
        for name, count in delta["prefixes"].items():
            prior = payload["data"][name]
            if name not in {"message_history", "effects"} or not 0 < count <= len(prior):
                raise ValueError("Invalid conversation checkpoint prefix.")
            next_payload["data"][name] = prior[:count] + next_payload["data"][name]
        payload, previous = next_payload, record
    return payload


def seal_checkpoint(checkpoint: AgentRunCheckpoint) -> str:
    payload = canonical_authorization_snapshot(checkpoint)
    if runtime_binary(_WRITE) is None:
        return get_encryption_service().encrypt(payload)
    sealed = _codec(payload, "seal")
    if not isinstance(sealed, str) or not sealed:
        raise ValueError("Invalid encrypted conversation checkpoint.")
    return sealed


def _startup(_binary: Path) -> dict[str, object]:
    return {"key": get_encryption_service().native_key()}


_round_writer = NativePostgresCommand("conversation-checkpoint-write", _WRITE, startup=_startup)
_deep_writer = NativePostgresCommand("conversation-checkpoint-write", _WRITE, startup=_startup)


def start_checkpoint_writer(*, deep: bool = False) -> None:
    (_deep_writer if deep else _round_writer).start()


async def stop_checkpoint_writer(*, deep: bool = False) -> None:
    await (_deep_writer if deep else _round_writer).stop()


def native_write_supported() -> bool:
    return runtime_binary(_WRITE) is not None


class _Saved(BaseModel):
    state: Literal["saved", "lost", "invalid"]
    tail: str | None = None
    appended: bool = False
    error: str | None = None


async def _write_native(
    payload: bytes, kind: Literal["round", "deep"], run_id: UUID, lease: UUID, driver: str,
    *, parent_tail: str | None = None, prefixes: dict[str, int] | None = None,
) -> _Saved:
    if len(payload) > _MAX_STORED_BYTES:
        raise ValueError("Checkpoint exceeds PostgreSQL storage bound.")

    async def decode(process: NativeProcess) -> _Saved:
        reply = await process.receive("settled", "error", timeout=30)
        if reply["kind"] == "error":
            raise NativePostgresError(str(reply["message"]))
        saved = _Saved.model_validate(reply["outcome"])
        if saved.state == "invalid":
            raise ValueError(saved.error or "Invalid conversation checkpoint.")
        return saved

    writer = _deep_writer if kind == "deep" else _round_writer
    return await writer.call({
        "kind": kind, "run": str(run_id), "lease": str(lease), "driver": driver,
        "size": len(payload), "parent_tail": parent_tail, "prefixes": prefixes or {},
    }, decode, body=payload)


async def save_deep_checkpoint(
    checkpoint: AgentRunCheckpoint, submission_id: UUID, lease_token: UUID, driver: str,
) -> None:
    if checkpoint.driver_code != driver or checkpoint.runtime_run_id != str(submission_id):
        raise ValueError("The checkpoint belongs to another Deep submission.")
    if native_write_supported():
        payload = await asyncio.to_thread(lambda: canonical_authorization_snapshot(checkpoint).encode())
        saved = await committed_native_write(lambda: _write_native(payload, "deep", submission_id, lease_token, driver))
        if saved.state != "saved":
            raise PermissionError("The Deep submission lease was lost.")
        return

    from datetime import datetime, timezone
    from sqlalchemy import select
    from .models import DeepSubmission

    sealed = await asyncio.to_thread(seal_checkpoint, checkpoint)
    async with get_db_session() as db:
        owned = await db.scalar(select(DeepSubmission).where(
            DeepSubmission.id == submission_id, DeepSubmission.lease_token == lease_token,
            DeepSubmission.state == "running", DeepSubmission.lease_until > datetime.now(timezone.utc),
        ).with_for_update())
        if owned is None:
            raise PermissionError("The Deep submission lease was lost.")
        owned.encrypted_checkpoint = sealed


def _encode(checkpoint: AgentRunCheckpoint, previous: CheckpointIndex | None, parent: str) -> tuple[str, bool, CheckpointIndex]:
    index = checkpoint.checkpoint_index()
    prefixes = index.unchanged_prefixes(previous)
    if prefixes:
        data = dict(checkpoint.data)
        for name, count in prefixes.items():
            data[name] = data[name][count:]
        value = {"checkpoint": replace(checkpoint, data=data), "prefixes": prefixes,
                 "parent": hashlib.sha256(parent.encode()).hexdigest()}
        plain = canonical_authorization_snapshot(value)
    else:
        plain = canonical_authorization_snapshot(checkpoint)
    return get_encryption_service().encrypt(plain), bool(prefixes), index


class RoundCheckpointWriter:
    def __init__(self, round_id: UUID, lease_token: UUID) -> None:
        self.round_id = round_id
        self.lease_token = lease_token
        self.previous: CheckpointIndex | None = None
        self.last_record = ""
        self.native_tail: str | None = None
        self.deltas = 0
        self.lock = asyncio.Lock()

    async def save(self, checkpoint: AgentRunCheckpoint) -> None:
        from .service import PROCESSING_ROUND_STATUSES

        if checkpoint.runtime_run_id != str(self.round_id):
            raise ValueError("The checkpoint belongs to another conversation round.")
        async with self.lock:
            previous = self.previous if self.deltas < _MAX_DELTAS else None
            if native_write_supported():
                await self._save_native(checkpoint, previous)
                return
            # A local executable downgrade cannot use a partial ciphertext as
            # the parent of a Python-written delta.
            if self.native_tail is not None:
                previous = None
            record, append, index = await asyncio.to_thread(_encode, checkpoint, previous, self.last_record)
            async with get_db_session() as db:
                owned = update(ConversationRound).where(
                    ConversationRound.id == self.round_id, ConversationRound.lease_token == self.lease_token,
                    ConversationRound.driver_code == checkpoint.driver_code,
                    ConversationRound.status.in_(PROCESSING_ROUND_STATUSES),
                    ConversationRound.lease_expires_at > func.clock_timestamp(),
                ).returning(ConversationRound.id).execution_options(synchronize_session=False)
                if append:
                    # Also fence an independent checkpoint writer on this lease.
                    # Fernet's trailing signature identifies the previously committed record.
                    saved = await db.scalar(owned.where(func.right(ConversationRound.encrypted_checkpoint, 32) ==
                        self.last_record[-32:]).values(encrypted_checkpoint=ConversationRound.encrypted_checkpoint + "\n" + record))
                    if saved is None:
                        record, append, index = await asyncio.to_thread(_encode, checkpoint, None, "")
                if not append and await db.scalar(owned.values(encrypted_checkpoint=record)) is None:
                    raise ConversationLeaseLostError(f"Conversation round lease lost for {self.round_id}")
            self.previous, self.last_record = index, record
            self.deltas = self.deltas + 1 if append else 0
            self.native_tail = None

    async def _save_native(self, checkpoint: AgentRunCheckpoint, previous: CheckpointIndex | None) -> None:
        def prepare() -> tuple[bytes, CheckpointIndex]:
            return canonical_authorization_snapshot(checkpoint).encode(), checkpoint.checkpoint_index()

        payload, index = await asyncio.to_thread(prepare)
        prefixes = index.unchanged_prefixes(previous)

        async def persist() -> None:
            saved = await _write_native(
                payload, "round", self.round_id, self.lease_token, checkpoint.driver_code,
                parent_tail=self.native_tail or self.last_record[-32:] or None, prefixes=prefixes,
            )
            if saved.state != "saved":
                raise ConversationLeaseLostError(f"Conversation round lease lost for {self.round_id}")
            if saved.tail is None or len(saved.tail) != 32:
                raise NativePostgresError("Native checkpoint writer did not acknowledge a parent tail.")
            self.previous, self.last_record, self.native_tail = index, "", saved.tail
            self.deltas = self.deltas + 1 if saved.appended else 0

        await committed_native_write(persist)
