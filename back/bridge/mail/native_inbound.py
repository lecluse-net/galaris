"""Transport for the Mail bridge's committed receipt operations."""

from typing import Literal
from uuid import UUID, uuid4

from pydantic import BaseModel

from core.database import NativePostgresCommand, NativePostgresError, committed_native_write
from core.native_runtime import NativeProcess, RuntimeFeature

from .contracts import MailConnectionConfig, MailMessageSummary


_worker = NativePostgresCommand("mail-inbound-receipts", RuntimeFeature.MAIL_INBOUND_RECEIPTS, capacity=4)
_COMMITTED_POLICY = RuntimeFeature.MAIL_COMMITTED_FUNCTION_POLICY


def supported() -> bool:
    return _worker.supported()


def committed_policy_supported() -> bool:
    return supported() and _worker.supported(_COMMITTED_POLICY)


def start() -> None:
    _worker.start()


async def stop() -> None:
    await _worker.stop()


class Outcome(BaseModel):
    state: Literal[
        "recorded", "matched", "denied", "delegate", "process", "admitted", "missing",
        "current", "renew", "host_lock", "blocked", "rejected", "invalid_reference", "changed", "task_missing",
    ]
    id: UUID | None = None
    authorization: UUID | None = None


async def _call(request: dict[str, object], *, feature: RuntimeFeature | None = None) -> Outcome:
    async def decode(process: NativeProcess) -> Outcome:
        frame = await process.receive("settled", "error", timeout=30)
        if frame["kind"] == "error":
            raise NativePostgresError(str(frame["message"]))
        return Outcome.model_validate(frame["outcome"])

    return await committed_native_write(lambda: _worker.call(request, decode, feature=feature))


async def record(config: MailConnectionConfig, summary: MailMessageSummary, *, dispatch: bool) -> UUID:
    reply = await _call({
        "operation": "record", "id": str(uuid4()), "connection": config.connection_id, "agent": config.agent_id,
        "label": config.agent_label, "reference": summary.ref, "sender": summary.from_address,
        "subject": summary.subject, "summary": summary.model_dump(mode="json"), "dispatch": dispatch,
    })
    if reply.state == "missing":
        raise PermissionError("Mail connection is no longer available")
    if reply.state != "recorded" or reply.id is None:
        raise NativePostgresError("The Mail receipt was not recorded.")
    return reply.id


async def match(connection: int, agent: int, reference: str, provider_id: str, sender: str) -> Outcome:
    return await _call({
        "operation": "match", "connection": connection, "agent": agent, "reference": reference,
        "provider_id": provider_id, "sender": sender,
    })


async def prepare(identifier: UUID) -> Outcome:
    return await _call({"operation": "prepare", "id": str(identifier)})


async def revalidate(identifier: UUID, connection: int, service: int, agent: int, reference: str,
                     generation: int, fingerprint: str) -> Outcome:
    return await _call({
        "operation": "revalidate", "id": str(identifier), "connection": connection, "agent": agent,
        "service": service, "reference": reference, "generation": generation, "fingerprint": fingerprint,
    }, feature=_COMMITTED_POLICY)


async def acknowledge(identifier: UUID, connection: int, agent: int, reference: str,
                      generation: int, fingerprint: str) -> Outcome:
    return await _call({
        "operation": "acknowledge", "id": str(identifier), "connection": connection, "agent": agent,
        "reference": reference, "generation": generation, "fingerprint": fingerprint,
    })
