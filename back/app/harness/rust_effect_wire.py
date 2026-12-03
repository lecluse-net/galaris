"""Correlate Rust tool decisions to one mounted operation."""

from typing import Any, Literal
from uuid import UUID

from app.agent import HarnessCheckpointError
from core.native_runtime import NativeProcess


class ToolEffectExchange:
    def __init__(
        self, process: NativeProcess, scope: Literal["task", "conversation"], call_id: str, operation_id: UUID,
    ) -> None:
        self.process = process
        self.prefix = f"{scope}-tool-"
        self.call_id = call_id
        self.operation_id = str(operation_id)

    async def send(self, kind: Literal["open", "fact", "outcome"], **facts: object) -> None:
        await self.process.send({
            **facts, "kind": self.prefix + kind, "call_id": self.call_id, "operation_id": self.operation_id,
        })

    async def next(self) -> dict[str, Any]:
        frame = await self.process.receive(self.prefix + "observe", self.prefix + "plan", self.prefix + "blocked")
        if frame.get("call_id") != self.call_id:
            raise HarnessCheckpointError("The Rust settlement belongs to another tool call.")
        if frame["kind"] == self.prefix + "blocked":
            raise HarnessCheckpointError(str(frame["reason"]))
        if frame.get("operation_id") != self.operation_id:
            raise HarnessCheckpointError("The Rust settlement belongs to another operation.")
        return frame
