"""DbAdmin contributions for canonical Messenger projections."""

import asyncio
from typing import Literal, TypedDict

from loguru import logger
from pydantic import TypeAdapter
from sqlalchemy.ext.asyncio import AsyncSession

from core import settings
from core.database import postgres_process
from core.dbadmin import DbAdminAction, DbAdminPhase, DbAdminReconciler, DbAdminRegistry
from core.native_runtime import RuntimeFeature, runtime_binary

from . import facade
from .contact_memory import MessengerContactRebuildResult, rebuild_messenger_contacts


_ADMISSION_CUTOVER = "app.messenger.close_legacy_inbound_admissions"
_CONTACT_IDENTITY_PARAMS = {
    "matrix": "user_id",
    "mail": "user_id",
    "telegram": "user_id",
    "nextcloud_talk": "login",
    "one_bot": "user_id",
    "whatsapp": "user_id",
}


class _Counts(TypedDict):
    rows_scanned: int
    contacts_synced: int
    ai_senders_skipped: int
    invalid_senders_skipped: int
    journal_rows_linked: int
    output_messages_linked: int
    conversation_rounds_linked: int
    tasks_linked: int
    failures: list[str]


class _Applied(TypedDict):
    kind: Literal["applied"]
    counts: _Counts


class _Progress(TypedDict):
    kind: Literal["progress"]


class _NotApplicable(TypedDict):
    kind: Literal["not_applicable"]


class _Error(TypedDict):
    kind: Literal["error"]
    message: str


_FRAME = TypeAdapter(_Applied | _Progress | _NotApplicable | _Error)


async def _native_contact_replay() -> MessengerContactRebuildResult | None:
    binary = runtime_binary(RuntimeFeature.MESSENGER_CONTACT_REPLAY)
    # A custom bridge changing a replayed channel's canonical parameter
    # remains with Python's live bridge registry.
    if binary is None or any(
        (spec.identity_param if (spec := facade.get_spec(kind)) is not None else "user_id") != expected
        for kind, expected in _CONTACT_IDENTITY_PARAMS.items()
    ):
        return None
    async with postgres_process(
        binary,
        "dbadmin-messenger-contact-replay",
        {},
        inherit_stderr=True,
        protected_environment={"ENCRYPTION_MASTER_KEY": settings.ENCRYPTION_MASTER_KEY},
    ) as process:
        while True:
            raw_frame = await process.receive(
                "progress", "applied", "not_applicable", "error",
                timeout=settings.DBADMIN_COMMAND_TIMEOUT_SECONDS,
            )
            frame = _FRAME.validate_python(raw_frame, strict=True)
            if frame["kind"] == "not_applicable" and set(raw_frame) != {"kind"}:
                raise RuntimeError("Native Messenger contact replay returned an invalid delegation receipt")
            if frame["kind"] != "progress":
                break
        # A transport error after possible writes is not proof of no effects.
        # Fall back only after a complete explicit not-applicable receipt and
        # a clean worker exit, never because a write or its response failed.
        async with asyncio.timeout(5):
            trailing = await process.reader.read(1)
            status = await process.wait()
    if frame["kind"] == "error":
        raise RuntimeError(f"Native Messenger contact replay exited {status}: {frame['message']}")
    if trailing or status != 0:
        raise RuntimeError(f"Native Messenger contact replay returned an incomplete receipt (exit {status})")
    if frame["kind"] == "not_applicable":
        return None
    if frame["kind"] != "applied":
        raise RuntimeError("Native Messenger contact replay returned no terminal receipt")
    counts = frame["counts"]
    return MessengerContactRebuildResult(
        rows_scanned=counts["rows_scanned"], contacts_synced=counts["contacts_synced"],
        ai_senders_skipped=counts["ai_senders_skipped"], invalid_senders_skipped=counts["invalid_senders_skipped"],
        journal_rows_linked=counts["journal_rows_linked"], output_messages_linked=counts["output_messages_linked"],
        conversation_rounds_linked=counts["conversation_rounds_linked"], tasks_linked=counts["tasks_linked"],
        failures=tuple(counts["failures"]),
    )


def _report_contacts(result: MessengerContactRebuildResult) -> None:
    logger.info("Messenger-contact reconciliation: {}", result.model_dump())
    if result.failures:
        raise RuntimeError(
            "Messenger-contact reconciliation failed for: "
            + ", ".join(result.failures)
        )


async def _reconcile_contacts(_session: AsyncSession) -> None:
    _report_contacts(await rebuild_messenger_contacts())


async def _reconcile_contacts_hybrid(session: AsyncSession) -> None:
    native = await _native_contact_replay()
    if native is None:
        await _reconcile_contacts(session)
    else:
        _report_contacts(native)


def register_dbadmin(registry: DbAdminRegistry) -> None:
    if _ADMISSION_CUTOVER in registry.native_action_keys("app.messenger"):
        registry.register_native_actions("app.messenger")
    else:
        # A mixed image may still carry a runtime with the previous catalogue.
        from .legacy_admission import (
            adds_durable_messenger_task_key,
            backfill_messenger_admissions,
            legacy_messenger_admissions_are_closed,
        )

        registry.register_action(DbAdminAction(
            key=_ADMISSION_CUTOVER,
            phase=DbAdminPhase.AFTER_EXPAND,
            checksum="v1-quarantine-replays-and-durable-task-key",
            predicate=adds_durable_messenger_task_key,
            handler=backfill_messenger_admissions,
            postcondition=legacy_messenger_admissions_are_closed,
        ))
    registry.register_native_reconcilers(
        "app.messenger",
        protected_environment=lambda: {"ENCRYPTION_MASTER_KEY": settings.ENCRYPTION_MASTER_KEY},
    )
    registry.register_reconciler(
        DbAdminReconciler(
            key="app.messenger.contact_memory",
            handler=_reconcile_contacts_hybrid,
            depends_on=(
                "app.memory.source_projections",
                "app.messenger.agent_identities",
            ),
        )
    )
