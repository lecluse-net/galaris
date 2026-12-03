"""Durable direct harness conversations and ordered replay of their visible activity."""

from __future__ import annotations

import asyncio
from collections.abc import Awaitable, Callable, Generator
from contextlib import AbstractContextManager, contextmanager
from datetime import datetime, timedelta, timezone
from typing import Any, Literal, NamedTuple, cast
from uuid import UUID, uuid4

from cryptography.fernet import InvalidToken
from loguru import logger
from pydantic import BaseModel
from sqlalchemy import exists, select
from sqlalchemy.orm import aliased
from sqlalchemy.sql import Select

from app.agent import AIMessage, ExecutionResult, ResolvedExecutionTarget, ResolvedModel, assess_checkpoint, classify_execution_error
from app.agent.contracts import AgentRunCheckpoint, CheckpointAssessment, ReasoningEffort, ScopedInferenceAdmission, ToolAuthorizationPending
from app.agent.facade import deep_execution_target, deep_harness_target, scoped_deep_driver, steer_deep_input, stream_deep_submission
from app.messenger import Message, Room, get_messenger, has_chat_room_access
from app.messenger.contracts import CHAT_EXPECTED_DEEP_KEY, COMPOSER_TEXT_FORMAT_KEY, InternalReplyRejected
from app.services.facade import authorization_context_pending, invalidate_authorization_context
from core.database import get_db, get_db_session
from core.i18n import normalize_language
from core.params import runtime_settings
from core.util import get_encryption_service

from . import native_scheduler, native_turn_admission
from .contracts import inference_binding, inference_limit, inference_tool_calls_used, public_ai_message, reserve_inference_tool
from .checkpoint_journal import (
    checkpoint_waits_for_authorization, inspect_deep_checkpoint, read_checkpoint_payload, save_deep_checkpoint,
    start_checkpoint_writer, stop_checkpoint_writer,
)
from .deep_failures import DeepFailureInfo, describe_deep_failure, read_deep_failures
from .directives import standard_composer_text
from .models import ConversationRoundMessage, DeepEvent, DeepRoomMode, DeepSession, DeepSubmission

DeepState = Literal["queued", "running", "waiting_approval", "completed", "failed", "interrupted", "cancelled", "steered"]
_TERMINAL_STATES = frozenset({"completed", "failed", "interrupted", "cancelled", "steered"})
_LEASE = timedelta(seconds=45)
_STANDALONE_TARGET_REF = "embedded:internal:standalone-deep/v1"
_MAX_ACTIVE = 16
_EVENT_BATCH_SIZE = 16
_EVENT_BATCH_SECONDS = 0.12
_HEARTBEAT_SECONDS = 2.0
_PROGRESS_TIMEOUT_SECONDS = 900.0
_STOP_TOOL_GRACE_SECONDS = 15.0
_CANCEL_WAIT_SECONDS = 20.0
_workers: set[asyncio.Task[None]] = set()
_closing: set[asyncio.Task[None]] = set()
_supervisor: asyncio.Task[None] | None = None
_wakeup: asyncio.Event | None = None
_listener: Callable[[UUID], Awaitable[None]] | None = None
_workspace_access: Callable[[UUID, int, UUID, int], Awaitable[dict[str, str | None]]] | None = None


def terminal_deep_submission_ids() -> Select[tuple[UUID]]:
    """Identify Deep runs that cannot admit another inference attempt."""
    return select(DeepSubmission.id).where(DeepSubmission.state.in_(_TERMINAL_STATES))


class DeepSubmissionInfo(BaseModel):
    id: UUID
    session_id: UUID
    message_id: UUID
    response_message_id: UUID | None
    state: str
    sequence: int
    stop_requested: bool
    has_activity: bool
    approvals: list[UUID]
    failure: DeepFailureInfo | None = None


class DeepRoomInfo(BaseModel):
    enabled: bool
    submissions: list[DeepSubmissionInfo]


class DeepActivityEvent(BaseModel):
    sequence: int
    kind: str
    payload: dict[str, object]


def register_deep_listener(listener: Callable[[UUID], Awaitable[None]]) -> None:
    global _listener
    _listener = listener


def register_deep_workspace_access(
    check: Callable[[UUID, int, UUID, int], Awaitable[dict[str, str | None]]],
) -> None:
    global _workspace_access
    _workspace_access = check


async def _notify(room_id: UUID) -> None:
    if _listener is not None:
        try:
            async with asyncio.timeout(2):
                await _listener(room_id)
        except Exception:
            logger.warning("Could not notify Chat of Deep activity in room {}", room_id)


def _wake() -> None:
    if _wakeup is not None:
        _wakeup.set()


def _workspace_id(message: Message) -> UUID | None:
    context = message.metadata_.get("repository_context")
    if not isinstance(context, dict):
        return None
    uri = str(cast(dict[str, object], context).get("displayed_repository_uri") or "")
    if uri.startswith("galaris://code/"):
        return UUID(uri.removeprefix("galaris://code/"))
    return None


def _deep_command_argument(text: str) -> str | None:
    command = "@deep"
    candidate = text.lstrip()
    if candidate[:len(command)].casefold() != command:
        return None
    suffix = candidate[len(command):]
    if suffix and not suffix[0].isspace():
        return None
    return suffix[2:] if suffix.startswith("\r\n") else suffix[1:]


def _deep_input_text(text: str) -> str:
    argument = _deep_command_argument(text)
    return text if argument is None else argument


def _is_deep_toggle(argument: str | None, *, has_attachments: bool) -> bool:
    return argument is not None and not argument.strip() and not has_attachments


def _session_target(session: DeepSession) -> ResolvedExecutionTarget:
    return deep_execution_target(ResolvedExecutionTarget.model_validate(session.target))


class ChatModeConflict(PermissionError):
    def __init__(self, deep_enabled: bool) -> None:
        super().__init__("The conversation mode changed before the message was sent.")
        self.deep_enabled = deep_enabled


async def verify_chat_input_mode(
    room_id: UUID, *, text: str, expected_deep: bool, direct: bool, has_attachments: bool,
) -> None:
    """Verify a new message in the journal transaction, with the room already locked."""
    argument = _deep_command_argument(text)
    if direct and argument is not None and not _is_deep_toggle(argument, has_attachments=has_attachments):
        return
    enabled = direct and bool(await get_db().scalar(select(DeepRoomMode.enabled).where(DeepRoomMode.room_id == room_id)))
    if enabled != expected_deep:
        raise ChatModeConflict(enabled)


async def _has_newer_deep_command(room_id: UUID, journal_position: int) -> bool:
    """Find a later journaled command that already reached Deep admission."""
    candidates = await get_db().stream_scalars(
        select(Message.text)
        .join(DeepSubmission, DeepSubmission.message_id == Message.id)
        .where(
            Message.messenger_room_id == room_id,
            Message.journal_position > journal_position,
            Message.text.ilike("%@deep%"),
        )
        .order_by(Message.journal_position.desc())
        .execution_options(yield_per=32, include_historized=True)
    )
    try:
        async for text in candidates:
            if _deep_command_argument(text) is not None:
                return True
        return False
    finally:
        await candidates.close()


async def admit_deep_input(message: Message, *, agent_id: int, connection_id: int) -> bool:
    """Choose Deep or prepare standard composer text under the room lock."""

    room_id = message.messenger_room_id
    if room_id is None or message.platform != "internal" or message.requester_user_id is None:
        return False
    argument = _deep_command_argument(message.text)
    has_attachments = bool(message.attachments or message.resource_uris)
    toggle = _is_deep_toggle(argument, has_attachments=has_attachments)
    async with get_db_session() as db:
        room = await db.scalar(select(Room).where(Room.id == room_id).with_for_update())
        if room is None or room.connection_id != connection_id:
            return False
        direct_room = room.kind == "direct"
        if direct_room and await db.scalar(select(DeepSubmission.id).where(DeepSubmission.message_id == message.id)):
            return True
        composer = (await db.get(Message, message.id) if COMPOSER_TEXT_FORMAT_KEY in message.metadata_ else None)
        if composer is not None and composer.metadata_.get(COMPOSER_TEXT_FORMAT_KEY) == "standard":
            message.text = composer.text
            return False
        mode = await db.get(DeepRoomMode, room_id) if direct_room else None
        confirmed_mode = message.metadata_.get(CHAT_EXPECTED_DEEP_KEY)
        enabled = confirmed_mode if isinstance(confirmed_mode, bool) else mode is not None and mode.enabled
        if not direct_room or (argument is None and not enabled):
            if composer is not None:
                text_format = composer.metadata_.get(COMPOSER_TEXT_FORMAT_KEY)
                composer.text = message.text = standard_composer_text(
                    composer.text, strip_topic=text_format == "composer_with_topic", has_attachments=has_attachments,
                )
                # Keep the original route if admission is retried after a subsequent toggle.
                composer.metadata_ = {**composer.metadata_, COMPOSER_TEXT_FORMAT_KEY: "standard"}
            return False
        # Recovery must preserve messages previously admitted in standard mode,
        # including messages with a prefix that was introduced after admission.
        if await db.scalar(select(ConversationRoundMessage.message_id).where(
            ConversationRoundMessage.message_id == message.id, ConversationRoundMessage.role == "input",
        )):
            return False
        if argument is not None and not await _has_newer_deep_command(room_id, message.journal_position):
            # A confirmed toggle keeps its direction even if another command reaches admission first.
            target_enabled = not enabled if toggle else True
            if mode is None:
                db.add(DeepRoomMode(room_id=room_id, enabled=target_enabled))
            else:
                mode.enabled = target_enabled
        if toggle:
            db.add(DeepSubmission(message_id=message.id, state="toggle"))
        else:
            driver_code, target = await deep_harness_target(agent_id)
            workspace_id = _workspace_id(message)
            session = await db.scalar(select(DeepSession).where(
                DeepSession.room_id == room_id, DeepSession.closed_at.is_(None),
            ))
            if session is not None:
                if session.workspace_bound and session.workspace_id is None and workspace_id is None:
                    raise PermissionError("The Deep checkout is no longer available. Select another checkout.")
                workspace_id = workspace_id or session.workspace_id
                if (session.agent_id, session.requester_user_id, session.workspace_id, session.driver_code, _session_target(session)) != (
                    agent_id, message.requester_user_id, workspace_id, driver_code, target,
                ):
                    if await db.scalar(select(DeepSubmission.id).where(
                        DeepSubmission.session_id == session.id,
                        DeepSubmission.state.in_(("queued", "running", "steering", "waiting_approval")),
                    ).limit(1)):
                        raise PermissionError("The current Deep session still has pending work.")
                    session.closed_at = datetime.now(timezone.utc)
                    await db.flush()
                    session = None
            if session is None:
                session = DeepSession(room_id=room_id, agent_id=agent_id, requester_user_id=message.requester_user_id,
                                      workspace_id=workspace_id, workspace_bound=workspace_id is not None,
                                      driver_code=driver_code, target=target.model_dump(mode="json"))
                db.add(session)
                await db.flush()
                if target.metadata.get("galaris_extensions") is True:
                    session.inference_credential = get_encryption_service().encrypt(f"galaris:deep:v1:{session.id}")
            db.add(DeepSubmission(message_id=message.id, session_id=session.id, state="queued"))
        await db.commit()
    await _notify(room_id)
    _wake()
    return True


async def deep_session_agent(session_id: UUID) -> int | None:
    return await get_db().scalar(select(DeepSession.agent_id).where(DeepSession.id == session_id))


async def authorize_deep_runtime(session_id: UUID, agent_id: int, *, admitted_driver: str | None = None) -> int:
    session = await get_db().get(DeepSession, session_id)
    if session is None or session.agent_id != agent_id or session.closed_at is not None:
        raise PermissionError("The Deep session is unavailable for this runtime.")
    await _authorize_deep_target(session.room_id, session.requester_user_id, agent_id,
                                 session.driver_code, session.target, admitted_driver=admitted_driver)
    return session.requester_user_id


async def _authorize_deep_target(
    room_id: UUID, requester: int, agent_id: int, driver_code: str, target: dict[str, object],
    *, admitted_driver: str | None,
) -> None:
    if (not await has_chat_room_access(requester, room_id)
            or (driver_code, deep_execution_target(ResolvedExecutionTarget.model_validate(target)))
            != await deep_harness_target(agent_id, admitted_driver=admitted_driver)):
        raise PermissionError("The Deep session is unavailable for this runtime.")


async def _authorize_deep_workspace(room_id: UUID, requester: int, agent_id: int,
                                    workspace: UUID | None, bound: bool) -> None:
    if bound and workspace is None:
        raise PermissionError("The Deep checkout is no longer available.")
    if workspace is not None:
        if _workspace_access is None:
            raise PermissionError("The Deep workspace is unavailable.")
        try:
            await _workspace_access(workspace, requester, room_id, agent_id)
        except FileNotFoundError as exc:
            raise PermissionError("The Deep workspace is unavailable.") from exc


async def authorize_deep_inference_access(
    room_id: UUID, requester: int, agent_id: int, *, driver_code: str, target: dict[str, object],
    workspace: UUID | None, workspace_bound: bool, checkpoint: str | None,
) -> None:
    """Revalidate live membership, driver and checkout ACL for the native snapshot."""
    if not scoped_deep_driver(driver_code):
        raise PermissionError("The embedded Deep submission is no longer active.")
    await _authorize_deep_target(room_id, requester, agent_id, driver_code, target, admitted_driver=driver_code)
    await _authorize_deep_workspace(room_id, requester, agent_id, workspace, workspace_bound)
    if checkpoint and await asyncio.to_thread(checkpoint_waits_for_authorization, checkpoint):
        raise ToolAuthorizationPending("Galaris is waiting for a tool authorization.")


async def _embedded_submission(
    session_id: UUID, submission_id: UUID, agent_id: int, *, lock: bool = False, include_waiting: bool = False,
) -> tuple[DeepSubmission, int]:
    active = (DeepSubmission.state == "running") & (DeepSubmission.lease_until > datetime.now(timezone.utc))
    if include_waiting:
        active = active | (DeepSubmission.state == "waiting_approval")
    stmt = select(DeepSubmission, DeepSession).join(DeepSession).where(
        DeepSubmission.id == submission_id, DeepSubmission.session_id == session_id,
        DeepSession.agent_id == agent_id, DeepSession.closed_at.is_(None),
        DeepSubmission.stop_requested.is_(False), active,
    ).execution_options(populate_existing=True)
    if lock:
        stmt = stmt.with_for_update(of=DeepSubmission)
    row = (await get_db().execute(stmt)).one_or_none()
    if row is None or not scoped_deep_driver(row[1].driver_code):
        raise PermissionError("The embedded Deep submission is no longer active.")
    item, session = row
    requester = await authorize_deep_runtime(session_id, agent_id, admitted_driver=session.driver_code)
    await _authorize_deep_workspace(session.room_id, requester, agent_id, session.workspace_id, session.workspace_bound)
    return item, requester


async def _admit_embedded_inference(
    session_id: UUID, submission_id: UUID, agent_id: int, model: ResolvedModel, lease_token: UUID,
) -> ScopedInferenceAdmission:
    if native_turn_admission.supported():
        async def authorize(proof: native_turn_admission.DeepAccess) -> None:
            async with get_db_session():
                await authorize_deep_inference_access(
                    proof.room, proof.requester, agent_id, driver_code=proof.driver, target=proof.target,
                    workspace=proof.workspace, workspace_bound=proof.workspace_bound, checkpoint=None,
                )

        return await native_turn_admission.admit_deep(
            submission_id, lease_token, session_id, agent_id, model, runtime_settings.TASK_AGENT_MAX_REQUESTS,
            runtime_settings.TASK_AGENT_MAX_TOOL_CALLS, authorize,
        )
    return await _admit_embedded_legacy(session_id, submission_id, agent_id, model, lease_token)


async def _admit_embedded_legacy(
    session_id: UUID, submission_id: UUID, agent_id: int, model: ResolvedModel, lease_token: UUID,
) -> ScopedInferenceAdmission:
    async with get_db_session():
        item, _ = await _embedded_submission(session_id, submission_id, agent_id, lock=True)
        snapshot = {"model_id": model.id, "model_code": model.code, "reasoning_effort": model.reasoning_effort}
        prior = item.inference_admission
        if item.lease_token != lease_token:
            raise PermissionError("The Deep submission lease was lost.")
        if prior is not None and any(prior.get(key) != value for key, value in snapshot.items()):
            raise PermissionError("The Deep submission already has a different admitted model.")
        request_limit = inference_limit(prior, "request_limit") or runtime_settings.TASK_AGENT_MAX_REQUESTS
        tool_call_limit = inference_limit(prior, "tool_call_limit") or runtime_settings.TASK_AGENT_MAX_TOOL_CALLS
        item.inference_admission = {**snapshot, "claim": str(lease_token), "request_limit": request_limit,
                                    "tool_call_limit": tool_call_limit, "tool_calls_used": inference_tool_calls_used(prior)}

    async def reserve_tool(previously_recorded: int) -> bool:
        async with get_db_session():
            owned, _ = await _embedded_submission(session_id, submission_id, agent_id, lock=True)
            if owned.lease_token != lease_token or owned.lease_until is None or owned.lease_until <= datetime.now(timezone.utc):
                raise PermissionError("The Deep tool attempt is no longer active.")
            reserved = reserve_inference_tool(owned.inference_admission, previously_recorded)
            if reserved is None:
                return False
            owned.inference_admission = reserved
            return True

    return ScopedInferenceAdmission(lease_token, request_limit, tool_call_limit, reserve_tool)


async def authorize_embedded_deep_inference(
    session_id: UUID, submission_id: UUID, agent_id: int, *, claim_id: UUID,
    model_id: int, model_code: str, reasoning_effort: ReasoningEffort | None,
    request_limit: int | None = None, model_loop: bool = False,
) -> int:
    item, requester = await _embedded_submission(session_id, submission_id, agent_id)
    admission = inference_binding(item.inference_admission)
    expected: dict[str, object] = {
        "claim": str(claim_id), "model_id": model_id, "model_code": model_code,
        "reasoning_effort": reasoning_effort,
    }
    if admission is not None and "request_limit" in admission:
        expected["request_limit"] = request_limit
    if item.lease_token != claim_id or admission != expected:
        raise PermissionError("The Deep inference does not match the admitted submission, model and request limit.")
    if model_loop and item.encrypted_checkpoint and await asyncio.to_thread(
        checkpoint_waits_for_authorization, item.encrypted_checkpoint,
    ):
        raise ToolAuthorizationPending("Galaris is waiting for a tool authorization.")
    return requester


def _embedded_context(session_id: UUID, submission_id: UUID) -> str:
    return f"deep:{session_id}:submission:{submission_id}"


def _context_ids(context: str) -> tuple[UUID, UUID | None]:
    if not context.startswith("deep:"):
        raise ValueError("Invalid Deep authorization context.")
    session, marker, submission = context.removeprefix("deep:").partition(":submission:")
    return UUID(session), UUID(submission) if marker else None


async def _authorization_scope(agent_id: int, context: str) -> dict[str, object] | None:
    try:
        session_id, submission_id = _context_ids(context)
        if submission_id is None:
            requester = await authorize_deep_runtime(session_id, agent_id)
        else:
            _, requester = await _embedded_submission(session_id, submission_id, agent_id, include_waiting=True)
    except (ValueError, PermissionError):
        return None
    db = get_db()
    session = await db.get(DeepSession, session_id)
    if session is None:
        return None
    snapshot: dict[str, object] = {
        "room": str(session.room_id), "workspace": str(session.workspace_id or ""), "requester": requester,
    }
    if submission_id is not None:
        return {**snapshot, "submission": str(submission_id)}
    if scoped_deep_driver(session.driver_code):
        return None
    if session.workspace_bound and session.workspace_id is None:
        return None
    if not await db.scalar(select(DeepSubmission.id).where(
        DeepSubmission.session_id == session_id, DeepSubmission.state == "running", DeepSubmission.stop_requested.is_(False),
    ).limit(1)):
        return None
    if session.workspace_id is not None:
        if _workspace_access is None:
            return None
        try:
            await _workspace_access(session.workspace_id, requester, session.room_id, agent_id)
        except (PermissionError, FileNotFoundError):
            return None
    return snapshot


async def _wake_authorization_context(agent_id: int, context: str) -> bool:
    try:
        session_id, submission_id = _context_ids(context)
    except ValueError:
        return False
    if submission_id is None:
        return False
    async with get_db_session() as db:
        row = (await db.execute(select(DeepSubmission, DeepSession.room_id, DeepSession.driver_code).join(DeepSession).where(
            DeepSubmission.id == submission_id, DeepSubmission.session_id == session_id,
            DeepSession.agent_id == agent_id,
        ).with_for_update(of=DeepSubmission))).one_or_none()
        if row is None or not scoped_deep_driver(row.driver_code):
            return True
        item, room_id, _ = row
        if item.state == "running":
            return False
        if item.state != "waiting_approval":
            return True
        if await authorization_context_pending(agent_id, context):
            return False
        item.state = "queued"
    await _notify(room_id)
    _wake()
    return True


async def deep_room_info(room_id: UUID, viewer_id: int) -> DeepRoomInfo:
    db = get_db()
    enabled = await db.scalar(select(DeepRoomMode.enabled).where(DeepRoomMode.room_id == room_id))
    activity_exists = select(DeepEvent.id).where(
        DeepEvent.submission_id == DeepSubmission.id, DeepEvent.kind == "activity",
    ).exists()
    rows = (await db.execute(select(DeepSubmission, activity_exists, DeepSession.driver_code)
        .join(DeepSession, DeepSession.id == DeepSubmission.session_id)
        .where(DeepSession.room_id == room_id)
        .order_by(DeepSubmission.created_at.desc(), DeepSubmission.id.desc()).limit(50))).all()
    submissions = [item for item, _, _ in rows]
    from app.services.facade import pending_context_approvals

    contexts = {item.id: (_embedded_context(item.session_id, item.id) if scoped_deep_driver(driver) else f"deep:{item.session_id}")
                for item, _, driver in rows if item.session_id is not None and item.state in ("running", "waiting_approval")}
    approvals = await pending_context_approvals(set(contexts.values()), approver_user_id=viewer_id)
    failures = await read_deep_failures(submissions)
    infos = [DeepSubmissionInfo(
        id=item.id, session_id=item.session_id, message_id=item.message_id,
        response_message_id=item.response_message_id,
        state="running" if item.state == "waiting_approval" else item.state, sequence=item.last_sequence,
        stop_requested=item.stop_requested, has_activity=has_activity,
        approvals=approvals.get(contexts.get(item.id, ""), []),
        failure=failures.get(item.id),
    ) for item, has_activity, _ in reversed(rows) if item.session_id is not None]
    return DeepRoomInfo(enabled=bool(enabled), submissions=infos)


async def deep_events(room_id: UUID, submission_id: UUID, after: int, limit: int) -> list[DeepActivityEvent] | None:
    db = get_db()
    if not await db.scalar(select(DeepSubmission.id).join(DeepSession)
                           .where(DeepSession.room_id == room_id, DeepSubmission.id == submission_id)):
        return None
    events = (await db.scalars(select(DeepEvent).where(
        DeepEvent.submission_id == submission_id, DeepEvent.sequence > after,
    ).order_by(DeepEvent.sequence).limit(limit))).all()
    return [DeepActivityEvent(sequence=item.sequence, kind=item.kind, payload=item.payload) for item in events]


async def stop_deep_submission(room_id: UUID, submission_id: UUID) -> bool:
    db = get_db()
    row = (await db.execute(select(DeepSubmission, DeepSession).join(DeepSession)
                          .where(DeepSession.room_id == room_id, DeepSubmission.id == submission_id)
                          .with_for_update(of=DeepSubmission))).one_or_none()
    if row is None:
        return False
    item, session = row
    active = item.state not in _TERMINAL_STATES
    if item.state in ("queued", "waiting_approval"):
        item.state = "cancelled"
    elif item.state == "running":
        if await _delivered_reply(item, session, reset_native=False) is None:
            item.stop_requested = True
        else:
            active = False
    await db.commit()
    if active and scoped_deep_driver(session.driver_code):
        await invalidate_authorization_context(session.agent_id, _embedded_context(session.id, item.id))
    await _notify(room_id)
    _wake()
    return True


class ClaimedSubmission(NamedTuple):
    submission: UUID
    room: UUID
    lease: UUID


async def _claim() -> ClaimedSubmission | None:
    if native_scheduler.supported():
        claim = await native_scheduler.claim_deep(
            int(_LEASE.total_seconds()), _MAX_ACTIVE, _notify_native_recovery, _return_unstarted_claim,
        )
        if claim is None:
            return None
        assert claim.room is not None  # The native acknowledgement validator enforces this.
        return ClaimedSubmission(claim.id, claim.room, claim.lease)
    return await _claim_legacy()


async def _notify_native_recovery(item: native_scheduler.Recovery) -> None:
    await _notify_recovery(item.id, item.session, item.room, item.agent, item.driver, item.state)


async def _notify_recovery(
    submission: UUID, session: UUID, room: UUID, agent: int, driver: str, state: str,
) -> None:
    if scoped_deep_driver(driver):
        context = _embedded_context(session, submission)
        if state == "waiting_approval":
            await _wake_authorization_context(agent, context)
        elif state == "interrupted":
            await invalidate_authorization_context(agent, context)
    await _notify(room)


async def _return_unstarted_claim(claim: native_scheduler.Claim) -> None:
    # No model or tool was launched. Preserve the checkpoint and allow another
    # worker to take the exact committed queue item unless Stop already won.
    await native_scheduler.return_deep(claim, _notify_native_recovery)
    _wake()


async def _claim_legacy() -> ClaimedSubmission | None:
    now = datetime.now(timezone.utc)
    async with get_db_session() as db:
        expired = (await db.execute(select(DeepSubmission, DeepSession).join(DeepSession)
            .where(DeepSubmission.state.in_(("running", "steering")), DeepSubmission.lease_until <= now,
                   DeepSession.target["target_ref"].astext.is_distinct_from(_STANDALONE_TARGET_REF))
            .limit(_MAX_ACTIVE).with_for_update(of=DeepSubmission, skip_locked=True))).all()
        for item, session in expired:
            if response_id := await _delivered_reply(item, session):
                item.state = "completed"
                item.response_message_id = response_id
            else:
                item.state = await _restore_checkpoint(item, session, allow_running=True) or "interrupted"
            item.lease_until = None
            item.lease_token = None
        running = aliased(DeepSubmission)
        claimed = (await db.execute(select(DeepSubmission, DeepSession.room_id).join(DeepSession)
            .where(DeepSubmission.state == "queued",
                   DeepSession.target["target_ref"].astext.is_distinct_from(_STANDALONE_TARGET_REF),
                   ~exists(select(running.id).where(running.session_id == DeepSession.id,
                       running.state.in_(("running", "steering", "waiting_approval")))))
            .join(Message, Message.id == DeepSubmission.message_id)
            .order_by(Message.journal_position)
            .limit(1).with_for_update(of=(DeepSession, DeepSubmission), skip_locked=True))).one_or_none()
        if claimed is not None:
            claimed[0].state = "running"
            claimed[0].lease_until = now + _LEASE
            claimed[0].lease_token = uuid4()
        await db.commit()
    for item, session in expired:
        await _notify_recovery(item.id, session.id, session.room_id, session.agent_id, session.driver_code, item.state)
    if claimed is None:
        return None
    item, room_id = claimed
    if item.lease_token is None:
        raise RuntimeError(f"Claimed Deep submission {item.id} has no lease.")
    return ClaimedSubmission(item.id, room_id, item.lease_token)


async def _heartbeat(submission_id: UUID, lease_token: UUID) -> Literal["running", "stop", "lost"]:
    if native_scheduler.supported():
        return await native_scheduler.renew(submission_id, lease_token, int(_LEASE.total_seconds()), deep=True)
    return await _heartbeat_legacy(submission_id, lease_token)


async def _heartbeat_legacy(submission_id: UUID, lease_token: UUID) -> Literal["running", "stop", "lost"]:
    async with get_db_session() as db:
        item = await db.scalar(select(DeepSubmission).where(DeepSubmission.id == submission_id).with_for_update())
        now = datetime.now(timezone.utc)
        if (item is None or item.state != "running" or item.lease_token != lease_token
                or item.lease_until is None or item.lease_until <= now):
            return "lost"
        item.lease_until = now + _LEASE
        await db.commit()
        return "stop" if item.stop_requested else "running"


def _read_checkpoint(stored: str) -> AgentRunCheckpoint:
    return _checkpoint_from_payload(read_checkpoint_payload(stored))


def _checkpoint_from_payload(payload: dict[str, Any]) -> AgentRunCheckpoint:
    return AgentRunCheckpoint(
        driver_code=payload["driver_code"], runtime_run_id=payload["runtime_run_id"],
        status=payload["status"], data=payload["data"],
        result=ExecutionResult.model_validate(payload["result"]) if payload.get("result") else None,
    )


def _checkpoint_verdict(
    stored: str, driver: str, submission: UUID, session: UUID,
) -> tuple[str, CheckpointAssessment] | None:
    inspected = inspect_deep_checkpoint(stored, driver, submission, session)
    if "assessment" in inspected:
        return str(inspected["status"]), CheckpointAssessment.model_validate(inspected["assessment"])
    if "legacy" in inspected:
        checkpoint = _checkpoint_from_payload(inspected["legacy"])
        if checkpoint.driver_code == driver and checkpoint.runtime_run_id == str(submission):
            return checkpoint.status, assess_checkpoint(checkpoint)
    return None


async def _restore_checkpoint(
    item: DeepSubmission, session: DeepSession, *, allow_running: bool = False,
) -> Literal["waiting_approval", "queued"] | None:
    if (not scoped_deep_driver(session.driver_code) or item.state != "running" or item.stop_requested
            or not item.encrypted_checkpoint):
        return None
    try:
        inspected = await asyncio.to_thread(
            _checkpoint_verdict, item.encrypted_checkpoint, session.driver_code, item.id, session.id,
        )
        if inspected is None:
            return None
        status, assessment = inspected
        if status == "waiting_for_authorization" and assessment.resumable:
            return "waiting_approval"
        if allow_running and status == "running" and assessment.state == "safe":
            return "queued"
    except Exception as exc:
        logger.warning("Cannot read Deep checkpoint for {} ({})", item.id, type(exc).__name__)
    return None


async def read_deep_scheduler_recovery(submission: UUID) -> Literal["waiting_approval", "queued", "interrupted"]:
    """Read the scoped driver verdict without touching the native submission lock."""
    db = get_db()
    item = await db.get(DeepSubmission, submission)
    session = await db.get(DeepSession, item.session_id) if item is not None and item.session_id is not None else None
    recovered = await _restore_checkpoint(item, session, allow_running=True) if item and session else None
    return recovered or "interrupted"


async def _delivered_reply(item: DeepSubmission, session: DeepSession, *, reset_native: bool = True) -> UUID | None:
    """Find the accepted reply to this input while the submission row is locked."""
    source = aliased(Message)
    response_id = await get_db().scalar(select(Message.id).join(source, source.id == item.message_id).where(
        Message.messenger_room_id == session.room_id,
        Message.connection_id == source.connection_id,
        Message.platform == "internal", Message.direction == "outbound", Message.status == "accepted",
        Message.reply_to == source.remote_message_id,
        Message.metadata_["deep_session"].astext == str(session.id),
        Message.metadata_["deep_submission"].astext == str(item.id),
    ).order_by(Message.journal_position).limit(1))
    if response_id is not None and reset_native:
        # The normal completion also commits native state. Rebuild from the
        # canonical messages when that commit was interrupted.
        session.native_session = None
        session.native_history = None
    return response_id


async def _can_commit_reply(submission_id: UUID, lease_token: UUID) -> bool:
    # Messenger owns the current journal transaction. Keep the submission lock
    # until that transaction commits so Stop sees either the flag or the reply.
    item = await get_db().scalar(select(DeepSubmission).where(DeepSubmission.id == submission_id).with_for_update())
    return (item is not None and item.state == "running" and item.lease_token == lease_token
            and not item.stop_requested and item.lease_until is not None and item.lease_until > datetime.now(timezone.utc))


async def _persist(
    submission_id: UUID, room_id: UUID, events: list[tuple[str, dict[str, object]]], *,
    state: DeepState = "running", native_session: str | None = None, response_message_id: UUID | None = None,
    native_history: str | None = None,
    failure: DeepFailureInfo | None = None,
    lease_token: UUID | None = None,
    recover_interrupted: bool = False,
    recover_running: bool = False,
) -> None:
    recovered: tuple[int, str] | None = None
    async with get_db_session() as db:
        item = await db.scalar(select(DeepSubmission).where(DeepSubmission.id == submission_id).with_for_update())
        if item is None or item.state in _TERMINAL_STATES or (lease_token is not None and item.lease_token != lease_token):
            return
        if state == "waiting_approval" and item.stop_requested:
            state = "interrupted"
        if recover_interrupted and item.session_id is not None:
            origin = await db.get(DeepSession, item.session_id)
            if origin is not None:
                if recovered_reply := await _delivered_reply(item, origin):
                    state, failure = "completed", None
                    response_message_id = recovered_reply
                elif resumed := await _restore_checkpoint(item, origin, allow_running=recover_running):
                    state, failure = resumed, None
                    if resumed == "waiting_approval":
                        recovered = origin.agent_id, _embedded_context(origin.id, item.id)
        if failure is not None:
            events = [*events, ("failure", failure.model_dump(mode="json"))]
        for kind, payload in events:
            item.last_sequence += 1
            db.add(DeepEvent(submission_id=submission_id, sequence=item.last_sequence, kind=kind, payload=payload))
        if (native_session or native_history is not None) and item.session_id is not None:
            session = await db.get(DeepSession, item.session_id)
            if session is not None:
                if native_session:
                    session.native_session = native_session[:512]
                if native_history is not None:
                    session.native_history = get_encryption_service().encrypt(native_history) if native_history else None
        if state in _TERMINAL_STATES:
            item.state = state
            item.lease_until = None
            item.lease_token = None
            item.response_message_id = response_message_id
        elif state in {"waiting_approval", "queued"}:
            item.state = state
            item.lease_until = None
            item.lease_token = None
        invalidated: tuple[int, str] | None = None
        if state in {"failed", "interrupted"} and item.session_id is not None:
            origin = await db.get(DeepSession, item.session_id)
            if origin is not None and scoped_deep_driver(origin.driver_code):
                invalidated = origin.agent_id, _embedded_context(origin.id, submission_id)
        await db.commit()
    if invalidated is not None:
        await invalidate_authorization_context(*invalidated)
    if recovered is not None:
        await _wake_authorization_context(*recovered)
    await _notify(room_id)


async def _history(session_id: UUID, agent_id: int, message: Message, *, include_media: bool = False) -> tuple[dict[str, Any], ...]:
    db = get_db()
    earlier = aliased(Message)
    paired = (await db.execute(select(earlier, DeepSubmission.response_message_id)
        .join(DeepSubmission, DeepSubmission.message_id == earlier.id)
        .where(DeepSubmission.session_id == session_id, DeepSubmission.state == "completed",
               earlier.journal_position < message.journal_position)
        .order_by(earlier.journal_position.desc()).limit(50))).all()
    reply_ids = [reply for _, reply in paired if reply is not None]
    replies = ({key: text for key, text in (await db.execute(
        select(Message.id, Message.text).where(Message.id.in_(reply_ids)),
    )).all()} if reply_ids else {})
    inputs: dict[UUID, dict[str, Any]] = {}
    if include_media and paired:
        from app.agent.contracts import TaskMessage
        from app.messenger import hydrate_messages

        inputs = {item.id: TaskMessage.from_messenger(item).model_dump(mode="json")
                  for item in await hydrate_messages([source for source, _ in paired])}
    history: list[dict[str, Any]] = []
    for source, reply_id in reversed(paired):
        history.append({**inputs.get(source.id, {}), "text": _deep_input_text(source.text)[:3000], "sender_is_ai": False})
        if reply_id is not None and reply_id in replies:
            history.append({"text": replies[reply_id][:3000], "sender_is_ai": True, "sender_agent_id": agent_id})
    return tuple(history)


async def _publish_events(
    submission_id: UUID, room_id: UUID, lease_token: UUID, incoming: asyncio.Queue[AIMessage | None],
) -> None:
    """Persist ordered batches even when the harness pauses mid-turn."""
    loop = asyncio.get_running_loop()
    batch: list[tuple[str, dict[str, object]]] = []
    next_flush = loop.time()

    async def flush(native_session: str | None = None) -> None:
        nonlocal next_flush
        if batch or native_session:
            await _persist(submission_id, room_id, batch, native_session=native_session, lease_token=lease_token)
            batch.clear()
            next_flush = loop.time() + _EVENT_BATCH_SECONDS

    while True:
        try:
            async with asyncio.timeout_at(next_flush if batch else None):
                message = await incoming.get()
        except TimeoutError:
            await flush()
            continue
        if message is None:
            await flush()
            return
        if message.native_session_ref:
            await flush(message.native_session_ref)
            continue
        if message.type == "text":
            for offset in range(0, len(message.content), 4000):
                batch.append(("text", {"content": message.content[offset:offset + 4000]}))
        else:
            batch.append(("activity", _public_event(message)))
        if len(batch) >= _EVENT_BATCH_SIZE or loop.time() >= next_flush:
            await flush()


async def _send(
    submission_id: UUID, room_id: UUID, lease_token: UUID, tool_lock: asyncio.Lock, progress: Callable[[], None],
    wait_for_runtime_capacity: Callable[[], AbstractContextManager[None]],
) -> None:
    # Keep tool context available across stream yields. Event and heartbeat writes
    # use their own short transactions, so the browser can reconnect mid-stream.
    async with get_db_session() as db:
        row = (await db.execute(select(DeepSubmission, DeepSession, Message).select_from(DeepSubmission)
               .join(DeepSession, DeepSession.id == DeepSubmission.session_id)
               .join(Message, Message.id == DeepSubmission.message_id)
               .where(DeepSubmission.id == submission_id, DeepSubmission.lease_token == lease_token,
                      DeepSubmission.state == "running"))).one_or_none()
        if row is None:
            return
        item, session, message = row
        actor = message.requester_user_id
        if actor is None or not await has_chat_room_access(actor, room_id):
            raise PermissionError("Access to the Deep conversation was revoked.")
        workspace: dict[str, str | None] = {}
        if session.workspace_bound and session.workspace_id is None:
            raise PermissionError("The Deep checkout is no longer available.")
        if session.workspace_id is not None:
            if _workspace_access is None:
                raise PermissionError("The Deep workspace is unavailable.")
            workspace = await _workspace_access(session.workspace_id, actor, room_id, session.agent_id)
        scoped = scoped_deep_driver(session.driver_code)
        history = (await _history(session.id, session.agent_id, message, include_media=scoped)
                   if scoped or not (session.native_session or session.native_history) else ())
        native_history = None
        if session.native_history:
            try:
                native_history = get_encryption_service().decrypt(session.native_history)
            except InvalidToken:
                if session.driver_code != "claude_embedded":
                    raise
                logger.warning("Discarding an unreadable Claude Deep transcript ({})", session.id)
        checkpoint = await asyncio.to_thread(_read_checkpoint, item.encrypted_checkpoint) if item.encrypted_checkpoint else None
        completed_history: str | None = None

        def save_native_history(value: str) -> None:
            nonlocal completed_history
            completed_history = value

        async def admit_inference(model: ResolvedModel) -> ScopedInferenceAdmission:
            return await _admit_embedded_inference(session.id, submission_id, session.agent_id, model, lease_token)

        async def save_checkpoint(value: AgentRunCheckpoint) -> None:
            await save_deep_checkpoint(value, submission_id, lease_token, session.driver_code)

        from app.messenger import deep_message_file_context

        file_ids, file_uris = await deep_message_file_context(message.id)
        resources = tuple({"uri": uri} for uri in dict.fromkeys((*file_uris, *message.resource_uris)))
        objective = _deep_input_text(message.text)
        if not objective.strip() and not resources:
            raise ValueError("A direct harness input requires text or a supported attachment.")
        await db.commit()
        target = _session_target(session)
        control = session.control_credential
        if target.metadata.get("authorization_enabled") is True and target.metadata.get("galaris_extensions") is True:
            now = datetime.now(timezone.utc)
            if control is None or session.control_expires_at is None or session.control_expires_at <= now:
                from app.services.facade import issue_deep_runtime_grant

                control = await issue_deep_runtime_grant(session.agent_id, target, session.id)
                session.control_credential = control
                session.control_expires_at = now + timedelta(days=6)
                await db.commit()
        events = stream_deep_submission(
            session_id=session.id, submission_id=submission_id, agent_id=session.agent_id,
            driver_code=session.driver_code, target=target,
            native_session=session.native_session, objective=objective, room_id=room_id,
            credential=session.inference_credential, requester_user_id=actor,
            control_credential=control,
            connection_id=message.connection_id, language=normalize_language(str(message.metadata_.get("language") or "")),
            message_data={"id": str(message.id), "message_id": str(message.id), "file_ids": file_ids,
                          "resource_uris": [resource["uri"] for resource in resources],
                          "requester_user_id": actor, **workspace},
            history=history, attachments=resources,
            native_history=native_history, save_native_history=save_native_history,
            admit_inference=admit_inference if scoped else None,
            resume_checkpoint=checkpoint, save_checkpoint=save_checkpoint if scoped else None,
            tool_lock=tool_lock if scoped else None,
            wait_for_runtime_capacity=wait_for_runtime_capacity,
        )
        incoming: asyncio.Queue[AIMessage | None] = asyncio.Queue(maxsize=_EVENT_BATCH_SIZE)
        final_text = ""
        final_native: str | None = None
        succeeded = False
        waiting = False
        failure: DeepFailureInfo | None = None
        try:
            async with asyncio.TaskGroup() as stream_tasks:
                publisher = stream_tasks.create_task(_publish_events(submission_id, room_id, lease_token, incoming))
                try:
                    async for event in events:
                        if event.message is not None:
                            if event.message.type != "text" or event.message.content.strip():
                                progress()
                            await incoming.put(event.message)
                        if event.result is not None:
                            progress()
                            final_text = event.result.result
                            native = event.result.metadata.get("deep_native_session")
                            final_native = native if isinstance(native, str) else None
                            succeeded = event.result.success
                            waiting = scoped and event.result.disposition == "waiting_for_authorization"
                            if not succeeded:
                                failure = describe_deep_failure(event.result.failure)
                finally:
                    try:
                        await events.aclose()
                    finally:
                        if not publisher.done():
                            await incoming.put(None)
                            await publisher
        except ExceptionGroup as exc:
            # Keep the original failure type available to the execution error classifier.
            if len(exc.exceptions) == 1:
                raise exc.exceptions[0] from None
            raise
        response_id = None
        stopped = await _heartbeat(submission_id, lease_token)
        if stopped == "lost":
            return
        if stopped == "stop":
            await _persist(submission_id, room_id, [], state="interrupted", native_session=final_native, lease_token=lease_token)
            return
        if waiting:
            async with get_db_session() as active_db:
                sealed = await active_db.scalar(select(DeepSubmission.encrypted_checkpoint).where(
                    DeepSubmission.id == submission_id, DeepSubmission.lease_token == lease_token,
                ))
            inspected = await asyncio.to_thread(
                _checkpoint_verdict, sealed, session.driver_code, submission_id, session.id,
            ) if sealed else None
            if inspected is None or inspected[0] != "waiting_for_authorization" or not inspected[1].resumable:
                raise ValueError("The Deep authorization cannot be paused without a durable continuation.")
            await _persist(submission_id, room_id, [], state="waiting_approval", lease_token=lease_token)
            return
        if succeeded and final_text:
            messenger = await get_messenger(message.connection_id)
            try:
                delivered = await messenger.send_to_room(room_id, final_text, reply_to=message.remote_message_id,
                    journal_metadata={"deep_session": str(session.id), "deep_submission": str(submission_id)},
                    commit_guard=lambda: _can_commit_reply(submission_id, lease_token))
                response_id = delivered.id
            except InternalReplyRejected:
                await _persist(submission_id, room_id, [], state="interrupted", lease_token=lease_token,
                               recover_interrupted=True)
                return
            finally:
                await messenger.close()
        await _persist(submission_id, room_id, [], state="completed" if succeeded else "failed",
                       native_session=final_native, response_message_id=response_id,
                       native_history=completed_history if succeeded else None, failure=failure, lease_token=lease_token)


def _public_event(message: AIMessage) -> dict[str, object]:
    return public_ai_message(message).model_dump(mode="json")


async def _steer_next(submission_id: UUID, room_id: UUID) -> None:
    """Forward a queued plain-text input only to a known native Codex turn."""
    async with get_db_session() as db:
        session = await db.scalar(select(DeepSession).join(DeepSubmission).where(
            DeepSubmission.id == submission_id, DeepSubmission.state == "running", DeepSubmission.stop_requested.is_(False),
        ))
        if (session is None or session.target.get("provider_code") != "codex"
                or not session.control_credential or not session.native_session):
            return
        row = (await db.execute(select(DeepSubmission, Message).join(Message, Message.id == DeepSubmission.message_id)
            .where(DeepSubmission.session_id == session.id, DeepSubmission.state == "queued")
            .order_by(Message.journal_position).limit(1).with_for_update(of=DeepSubmission))).one_or_none()
        if row is None:
            return
        queued, message = row
        objective = _deep_input_text(message.text)
        if not objective.strip() or message.resource_uris or message.attachments:
            return
        from app.services.facade import authorization_context_pending

        if (await authorization_context_pending(session.agent_id, f"deep:{session.id}")
                or await _authorization_scope(session.agent_id, f"deep:{session.id}") is None):
            return
        queued.state = "steering"
        queued.lease_until = datetime.now(timezone.utc) + _LEASE
        await db.commit()
        try:
            accepted = await steer_deep_input(session.driver_code, _session_target(session),
                                              session.id, session.control_credential, objective)
        except Exception:
            await _persist(queued.id, room_id, [], state="interrupted")
        else:
            if accepted:
                await _persist(queued.id, room_id, [], state="steered")
            else:
                # A definite 'no active turn' occurs before the native RPC.
                queued.state = "queued"
                queued.lease_until = None
                await db.commit()
                _wake()


def _closed(task: asyncio.Task[None]) -> None:
    _closing.discard(task)
    if not task.cancelled() and (error := task.exception()) is not None:
        logger.warning("Deep action failed during shutdown ({})", type(error).__name__)
    _wake()


async def _cancel_work(work: asyncio.Task[None]) -> None:
    work.cancel()
    _, pending = await asyncio.wait({work}, timeout=_CANCEL_WAIT_SECONDS)
    if pending:
        # Keep counting the owner against backend capacity until it exits.
        # Its submission can be fenced and the room can move on independently.
        _closing.add(work)
        work.add_done_callback(_closed)
    else:
        _closed(work)


async def _run(submission_id: UUID, room_id: UUID, token: UUID) -> None:
    # A worker may start after its lease was replaced. Always carry the
    # committed token through the handoff instead of adopting the live token.
    loop = asyncio.get_running_loop()
    last_progress = loop.time()
    waiting_for_capacity = False
    stop_since: float | None = None

    def progress() -> None:
        nonlocal last_progress
        last_progress = loop.time()

    @contextmanager
    def wait_for_runtime_capacity() -> Generator[None]:
        nonlocal waiting_for_capacity
        waiting_for_capacity = True
        try:
            yield
        finally:
            progress()
            waiting_for_capacity = False

    tool_lock = asyncio.Lock()
    work = asyncio.create_task(_send(submission_id, room_id, token, tool_lock, progress, wait_for_runtime_capacity))
    try:
        while not work.done():
            done, _ = await asyncio.wait({work}, timeout=_HEARTBEAT_SECONDS)
            if done:
                await work
                return
            heartbeat = await _heartbeat(submission_id, token)
            now = loop.time()
            if heartbeat == "stop" and stop_since is None:
                stop_since = now
            busy = tool_lock.locked()
            stuck_stop = heartbeat == "stop" and busy and stop_since is not None and now - stop_since >= _STOP_TOOL_GRACE_SECONDS
            stalled = (heartbeat == "running" and not waiting_for_capacity
                       and now - last_progress >= _PROGRESS_TIMEOUT_SECONDS)
            if stuck_stop or stalled:
                failure = DeepFailureInfo(code="effect_unknown" if busy else "timeout")
                # Revoke the lease before interrupting work with no confirmed
                # outcome. Existing delivery and approval receipts still win.
                try:
                    await _persist(submission_id, room_id, [], state="failed", failure=failure,
                                   lease_token=token, recover_interrupted=True)
                finally:
                    await _cancel_work(work)
                return
            if heartbeat == "stop" and busy:
                continue
            if heartbeat != "running":
                await _cancel_work(work)
                await _persist(submission_id, room_id, [], state="interrupted", lease_token=token,
                               recover_interrupted=True)
                return
            try:
                await _steer_next(submission_id, room_id)
            except Exception as exc:
                logger.warning("Could not check queued Deep input for {} ({})", submission_id, type(exc).__name__)
        await work
    except asyncio.CancelledError:
        await _cancel_work(work)
        await _persist(submission_id, room_id, [], state="interrupted", lease_token=token,
                       recover_interrupted=True, recover_running=True)
        raise
    except Exception as exc:
        if not work.done():
            await _cancel_work(work)
            await _persist(submission_id, room_id, [], state="interrupted", lease_token=token, recover_interrupted=True)
            return
        logger.warning("Deep submission {} failed ({})", submission_id, type(exc).__name__)
        await _persist(submission_id, room_id, [], state="failed", failure=describe_deep_failure(
            classify_execution_error(exc), error_type=type(exc).__name__, message=str(exc),
        ), lease_token=token, recover_interrupted=True)
    finally:
        _wake()


async def _loop() -> None:
    assert _wakeup is not None
    wakeup = _wakeup
    while True:
        wakeup.clear()
        try:
            while len(_workers) + len(_closing) < _MAX_ACTIVE and (work := await _claim()) is not None:
                task = asyncio.create_task(_run(*work), name=f"deep:{work.submission}")
                _workers.add(task)
                task.add_done_callback(_workers.discard)
        except Exception:
            logger.exception("Deep scheduler could not claim work")
        try:
            await asyncio.wait_for(wakeup.wait(), timeout=2)
        except TimeoutError:
            pass


async def start_deep() -> None:
    global _supervisor, _wakeup
    if not deep_running():
        from app.services.facade import register_authorization_context_guard, register_authorization_waker

        register_authorization_context_guard("deep", _authorization_scope)
        register_authorization_waker("conversation-deep", _wake_authorization_context)
        _wakeup = asyncio.Event()
        start_checkpoint_writer(deep=True)
        native_turn_admission.start(deep=True)
        native_scheduler.start(deep=True)
        _supervisor = asyncio.create_task(_loop(), name="deep-scheduler")


async def stop_deep() -> None:
    global _supervisor, _wakeup
    tasks = [*_workers, *([_supervisor] if _supervisor is not None else [])]
    for task in tasks:
        task.cancel()
    await asyncio.gather(*tasks, return_exceptions=True)
    if _closing:
        await asyncio.wait(set(_closing), timeout=_CANCEL_WAIT_SECONDS)
    _supervisor = None
    _wakeup = None
    await stop_checkpoint_writer(deep=True)
    await native_turn_admission.stop(deep=True)
    await native_scheduler.stop(deep=True)


def deep_running() -> bool:
    return _supervisor is not None and not _supervisor.done()
