"""Adapt persisted receipt identities to the shared Rust replay loop."""

import json
from asyncio import timeout
from collections.abc import Mapping, Sequence
from typing import Any, Protocol
from uuid import UUID

from pydantic import BaseModel

from app.agent import HarnessCheckpointError
from app.agent.contracts import ToolEffectPolicy
from core.native_runtime import NativeProcess

_MAX_JOURNAL = (1 << 30) - 1
_TOOL_CONTROL_FIELDS = frozenset({"kind", "external_read", "receipt_index", "ordinal", "saved_operation"})


class _Receipt(Protocol):
    @property
    def operation_id(self) -> UUID: ...
    @property
    def call(self) -> BaseModel: ...
    @property
    def policy(self) -> ToolEffectPolicy: ...


class _Slot(Protocol):
    @property
    def id(self) -> UUID: ...
    @property
    def attempt_id(self) -> UUID: ...
    @property
    def receipts(self) -> Sequence[_Receipt]: ...


def _index(frame: Mapping[str, Any], key: str) -> int:
    value: object = frame.get(key)
    if not isinstance(value, int) or isinstance(value, bool) or value < 0:
        raise HarnessCheckpointError("Invalid native replay position.")
    return value


def tool_call(frame: Mapping[str, Any]) -> dict[str, Any]:
    return {key: value for key, value in frame.items() if key not in _TOOL_CONTROL_FIELDS}


class LoopReplay:
    def __init__(self, *, native: bool) -> None:
        self.native = native
        self._legacy_slot = self._legacy_receipt = self._legacy_used = 0

    async def open(
        self, process: NativeProcess, frame: dict[str, Any], attempt: UUID, slots: Sequence[_Slot],
        policies: Mapping[str, ToolEffectPolicy],
    ) -> None:
        if not self.native:
            await process.send(frame)
            return
        snapshot = json.dumps({
            "slots": [{
                "id": str(slot.id), "attempt_id": str(slot.attempt_id),
                "receipts": [{**receipt.call.model_dump(mode="json"), "operation_id": str(receipt.operation_id),
                              "policy": receipt.policy} for receipt in slot.receipts],
            } for slot in slots],
            "policies": dict(policies),
        }, ensure_ascii=False, separators=(",", ":"), allow_nan=False).encode()
        if len(snapshot) > _MAX_JOURNAL:
            raise HarnessCheckpointError("The saved replay journal exceeds its storage bound.")
        await process.send({**frame, "replay": {"attempt_id": str(attempt), "size": len(snapshot)}})
        if snapshot:
            async with timeout(30):
                process.writer.write(snapshot)
                await process.writer.drain()

    def before_boundary(self, entry: _Slot | None) -> None:
        if not self.native and entry is not None and self._legacy_receipt != len(entry.receipts):
            raise HarnessCheckpointError("The loop did not consume its recorded tool receipts.")

    async def next_frame(self, process: NativeProcess) -> dict[str, Any]:
        frame = await process.receive("infer", "tool", "complete", "recovered", "protocol-rejected", "replay-rejected")
        if frame["kind"] == "replay-rejected":
            raise HarnessCheckpointError(f"The Rust replay was rejected: {frame['reason']}.")
        return frame

    def inference(self, frame: Mapping[str, Any], entries: Sequence[_Slot]) -> int:
        if not self.native:
            slot = self._legacy_slot
            self._legacy_slot += 1
            self._legacy_receipt = 0
            return slot
        slot = _index(frame, "slot")
        previous = str(entries[slot].id) if slot < len(entries) else None
        if slot > len(entries) or frame["saved_inference"] != previous:
            raise HarnessCheckpointError("The Rust inference does not match the saved slot.")
        return slot

    def receipt(self, frame: Mapping[str, Any], entry: _Slot) -> tuple[int, int]:
        if not self.native:
            return self._legacy_receipt, self._legacy_used
        index = _index(frame, "receipt_index")
        previous = str(entry.receipts[index].operation_id) if index < len(entry.receipts) else None
        if index > len(entry.receipts) or frame["saved_operation"] != previous:
            raise HarnessCheckpointError("The Rust tool does not match the saved receipt.")
        return index, _index(frame, "ordinal")

    def acknowledged(self) -> None:
        if not self.native:
            self._legacy_receipt += 1
            self._legacy_used += 1

    def ended(self, frame: Mapping[str, Any], slots: Sequence[_Slot]) -> bool:
        return (_index(frame, "slot") + 1 if self.native else self._legacy_slot) == len(slots)
