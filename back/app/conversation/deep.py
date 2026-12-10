"""Durable direct harness conversations and ordered replay of their visible activity."""

from __future__ import annotations

import asyncio
from collections.abc import Awaitable, Callable, Collection, Generator
from contextlib import AbstractContextManager, contextmanager
from datetime import datetime, timedelta, timezone
from typing import Any, Literal, cast
from uuid import UUID, uuid4

from cryptography.fernet import InvalidToken
from loguru import logger
from pydantic import BaseModel
from sqlalchemy import exists, func, literal, select
from sqlalchemy.dialects.postgresql import JSONB
from sqlalchemy.orm import aliased
from sqlalchemy.sql import ColumnElement, Select

from app.agent import AIMessage, ExecutionResult, ResolvedExecutionTarget, ResolvedModel, assess_checkpoint, classify_execution_error
from app.agent.contracts import AgentRunCheckpoint, ReasoningEffort, ScopedInferenceAdmission, ToolAuthorizationPending
from app.agent.facade import deep_execution_target, deep_harness_target, stream_deep_submission
from app.messenger import (
    Message, NativeMessengerRoom, Room, copy_internal_history, create_internal_room,
    get_messenger, has_chat_room_access, human_external_id, observe_contact,
)
from app.messenger.contracts import CHAT_EXPECTED_DEEP_KEY, COMPOSER_TEXT_FORMAT_KEY, InternalReplyRejected
from app.services.facade import authorization_context_pending, canonical_authorization_snapshot, invalidate_authorization_context
from core.database import get_db, get_db_session
from core.i18n import normalize_language
from core.params import runtime_settings
from core.util import get_encryption_service

from .contracts import inference_binding, inference_limit, inference_tool_calls_used, public_ai_message, reserve_inference_tool
from .checkpoint_journal import checkpoint_waits_for_authorization, read_checkpoint_payload
from .deep_failures import DeepFailureInfo, describe_deep_failure, read_deep_failures
from .directives import standard_composer_text
from .models import ConversationRoundMessage, DeepEvent, DeepRoomMode, DeepSession, DeepSubmission

DeepState = Literal["queued", "running", "waiting_approval", "completed", "failed", "interrupted", "cancelled", "steered"]
_TERMINAL_STATES = frozenset({"completed", "failed", "interrupted", "cancelled", "steered"})
_LEASE = timedelta(seconds=45)
_MAX_ACTIVE = 16
_EVENT_BATCH_SIZE = 16
_EVENT_BATCH_SECONDS = 0.12
_HEARTBEAT_SECONDS = 2.0
_PROGRESS_TIMEOUT_SECONDS = 900.0
_STOP_TOOL_GRACE_SECONDS = 15.0
_CANCEL_WAIT_SECONDS = 20.0
_RUST_NATIVE_TEXT = "rust_native_text"
_workers: set[asyncio.Task[None]] = set()
_closing: set[asyncio.Task[None]] = set()
_supervisor: asyncio.Task[None] | None = None
_wakeup: asyncio.Event | None = None
_listener: Callable[[UUID], Awaitable[None]] | None = None
_workspace_access: Callable[[UUID, int, UUID, int], Awaitable[dict[str, str | None]]] | None = None
_workspace_link: Callable[[UUID, UUID, int], Awaitable[None]] | None = None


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
    can_fork: bool = False
    can_steer: bool = False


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
    link: Callable[[UUID, UUID, int], Awaitable[None]] | None = None,
) -> None:
    global _workspace_access, _workspace_link
    _workspace_access = check
    _workspace_link = link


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


def _deep_command_argument(text: str, command: str = "@deep") -> str | None:
    candidate = text.lstrip()
    if candidate[:len(command)].casefold() != command:
        return None
    suffix = candidate[len(command):]
    if suffix and not suffix[0].isspace():
        return None
    return suffix[2:] if suffix.startswith("\r\n") else suffix[1:]


def _deep_input_text(text: str, *, claude: bool = False) -> str:
    argument = _deep_command_argument(text)
    if argument is None and claude:
        redirect = _deep_command_argument(text, "@steer")
        if redirect and redirect.strip():
            return redirect
    return text if argument is None else argument


def _is_deep_toggle(argument: str | None, *, has_attachments: bool) -> bool:
    return argument is not None and not argument.strip() and not has_attachments


def _session_target(session: DeepSession) -> ResolvedExecutionTarget:
    return deep_execution_target(ResolvedExecutionTarget.model_validate(session.target))


def _rust_owned(session: DeepSession) -> bool:
    metadata = session.target.get("metadata")
    return isinstance(metadata, dict) and cast(dict[str, object], metadata).get(_RUST_NATIVE_TEXT) is True


def _python_deep_session() -> ColumnElement[bool]:
    # Keep historical sessions with missing metadata, and match the Rust JSON
    # boolean exactly. A string label cannot change runtime ownership.
    return DeepSession.target["metadata"][_RUST_NATIVE_TEXT].is_distinct_from(literal(True, type_=JSONB))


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
    invalidated: list[tuple[int, str]] = []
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
        session = None if toggle else await db.scalar(select(DeepSession).where(
            DeepSession.room_id == room_id, DeepSession.closed_at.is_(None),
        ))
        if session is not None and _rust_owned(session):
            raise PermissionError("The active Deep session runs in the Rust backend.")
        if argument is not None and not await _has_newer_deep_command(room_id, message.journal_position):
            # A confirmed toggle keeps its direction even if another command reaches admission first.
            target_enabled = not enabled if toggle else True
            if mode is None:
                db.add(DeepRoomMode(room_id=room_id, enabled=target_enabled))
            else:
                mode.enabled = target_enabled
        # A late retry must not reopen an old checkout or change the current target.
        newer_session = None if toggle else await db.scalar(select(DeepSubmission.session_id)
            .select_from(DeepSubmission)
            .join(Message, DeepSubmission.message_id == Message.id)
            .join(DeepSession, DeepSubmission.session_id == DeepSession.id)
            .where(DeepSession.room_id == room_id, DeepSession.requester_user_id == message.requester_user_id,
                   Message.journal_position > message.journal_position)
            .order_by(Message.journal_position).limit(1))
        if toggle:
            db.add(DeepSubmission(message_id=message.id, state="toggle"))
        elif newer_session is not None:
            db.add(DeepSubmission(message_id=message.id, session_id=newer_session, state="cancelled"))
        else:
            driver_code, target = await deep_harness_target(agent_id)
            workspace_id = _workspace_id(message)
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
            redirect = _deep_command_argument(message.text, "@steer")
            redirected_id = None
            # Dispatch can be retried out of order after the journal commits.
            if driver_code == "claude_embedded" and redirect and redirect.strip() and not has_attachments:
                redirected_id = await db.scalar(select(DeepSubmission.id).where(
                    DeepSubmission.session_id == session.id, DeepSubmission.state == "running",
                    DeepSubmission.stop_requested.is_(False),
                ))
            if redirected_id is None:
                invalidated = await _replace_unanswered(session)
            db.add(DeepSubmission(message_id=message.id, session_id=session.id, state="queued",
                                  redirects_submission_id=redirected_id))
        await db.commit()
    _wake()
    for agent, context in invalidated:
        try:
            await invalidate_authorization_context(agent, context)
        except Exception as exc:
            # The stop/terminal state already revoked dispatch authority.
            logger.warning("Could not clear approval for superseded Deep input in {} ({})", room_id, type(exc).__name__)
    await _notify(room_id)
    return True


async def _replace_unanswered(session: DeepSession) -> list[tuple[int, str]]:
    """Keep delivered replies and reuse Stop for the previous unanswered turn."""
    db = get_db()
    pending = (await db.scalars(select(DeepSubmission).where(
        DeepSubmission.session_id == session.id,
        DeepSubmission.state.in_(("queued", "running", "steering", "waiting_approval")),
    ).order_by(DeepSubmission.id).with_for_update())).all()
    invalidated: list[tuple[int, str]] = []
    if session.control_credential is not None:
        # A legacy session-wide grant must not follow the successor.
        session.control_credential = None
        session.control_expires_at = None
        invalidated.append((session.agent_id, f"deep:{session.id}"))
    for item in pending:
        if item.response_message_id is not None or (
            item.state == "running" and await _delivered_reply(item, session, reset_native=False) is not None
        ):
            continue
        if item.state == "running":
            # Fences publication immediately while allowing a tool already in
            # flight to return its receipt using the existing Stop grace period.
            item.stop_requested = True
        else:
            item.state = "cancelled"
            item.lease_token = None
            item.lease_until = None
        if session.driver_code != "internal":
            invalidated.append((session.agent_id, _embedded_context(session.id, item.id)))
    return invalidated


async def deep_session_agent(session_id: UUID) -> int | None:
    return await get_db().scalar(select(DeepSession.agent_id).where(DeepSession.id == session_id))


async def authorize_deep_runtime(session_id: UUID, agent_id: int, *, admitted_claude: bool = False) -> int:
    session = await get_db().get(DeepSession, session_id)
    if (session is None or _rust_owned(session) or session.agent_id != agent_id or session.closed_at is not None
            or not await has_chat_room_access(session.requester_user_id, session.room_id)
            or (session.driver_code, _session_target(session)) != await deep_harness_target(
                agent_id, admitted_claude=admitted_claude,
            )):
        raise PermissionError("The Deep session is unavailable for this runtime.")
    return session.requester_user_id


async def _embedded_submission(
    session_id: UUID, submission_id: UUID, agent_id: int, *, lock: bool = False, include_waiting: bool = False,
) -> tuple[DeepSubmission, int]:
    active = (DeepSubmission.state == "running") & (DeepSubmission.lease_until > datetime.now(timezone.utc))
    if include_waiting:
        active = active | (DeepSubmission.state == "waiting_approval")
    stmt = select(DeepSubmission, DeepSession).join(DeepSession).where(
        DeepSubmission.id == submission_id, DeepSubmission.session_id == session_id,
        DeepSession.agent_id == agent_id, DeepSession.closed_at.is_(None),
        DeepSession.driver_code == "claude_embedded", DeepSubmission.stop_requested.is_(False), active,
        _python_deep_session(),
    ).execution_options(populate_existing=True)
    if lock:
        stmt = stmt.with_for_update(of=DeepSubmission)
    row = (await get_db().execute(stmt)).one_or_none()
    if row is None:
        raise PermissionError("The embedded Deep submission is no longer active.")
    item, session = row
    requester = await authorize_deep_runtime(session_id, agent_id, admitted_claude=True)
    if session.workspace_bound and session.workspace_id is None:
        raise PermissionError("The Deep checkout is no longer available.")
    if session.workspace_id is not None:
        if _workspace_access is None:
            raise PermissionError("The Deep workspace is unavailable.")
        try:
            await _workspace_access(session.workspace_id, requester, session.room_id, agent_id)
        except FileNotFoundError as exc:
            raise PermissionError("The Deep workspace is unavailable.") from exc
    return item, requester


async def _admit_embedded_inference(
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
        request_limit = inference_limit(prior, "request_limit") or runtime_settings.WORK_AGENT_MAX_REQUESTS
        tool_call_limit = inference_limit(prior, "tool_call_limit") or runtime_settings.WORK_AGENT_MAX_TOOL_CALLS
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
        db = get_db()
        session = await db.get(DeepSession, session_id)
        if session is None:
            return None
        if _rust_owned(session):
            return await _rust_waiting_scope(session, submission_id, agent_id)
        if submission_id is not None and session.driver_code == "claude_embedded":
            _, requester = await _embedded_submission(session_id, submission_id, agent_id, include_waiting=True)
        else:
            requester = await authorize_deep_runtime(session_id, agent_id)
    except (ValueError, PermissionError):
        return None
    snapshot: dict[str, object] = {
        "room": str(session.room_id), "workspace": str(session.workspace_id or ""), "requester": requester,
    }
    if session.driver_code == "claude_embedded" and submission_id is not None:
        return {**snapshot, "submission": str(submission_id)}
    if session.driver_code == "claude_embedded" or (submission_id is None and session.control_credential is None):
        return None
    if session.workspace_bound and session.workspace_id is None:
        return None
    active = await db.scalar(select(DeepSubmission.id).where(
        DeepSubmission.session_id == session_id, DeepSubmission.state == "running", DeepSubmission.stop_requested.is_(False),
        DeepSubmission.lease_until > datetime.now(timezone.utc),
    ))
    if active is None or (submission_id is not None and active != submission_id):
        return None
    if session.workspace_id is not None:
        if _workspace_access is None:
            return None
        try:
            await _workspace_access(session.workspace_id, requester, session.room_id, agent_id)
        except (PermissionError, FileNotFoundError):
            return None
    return {**snapshot, "submission": str(submission_id)} if submission_id is not None else snapshot


async def _rust_waiting_scope(
    session: DeepSession, submission_id: UUID | None, agent_id: int,
) -> dict[str, object] | None:
    """Keep shared human approval controls available for a parked Rust turn."""
    if (submission_id is None or session.agent_id != agent_id or session.driver_code != "claude_embedded"
            or session.closed_at is not None or session.workspace_bound or session.workspace_id is not None
            or not await has_chat_room_access(session.requester_user_id, session.room_id)):
        return None
    parked = await get_db().scalar(select(DeepSubmission.id)
        .join(Message, Message.id == DeepSubmission.message_id)
        .join(Room, Room.id == Message.messenger_room_id)
        .where(
            DeepSubmission.id == submission_id, DeepSubmission.session_id == session.id,
            DeepSubmission.state == "waiting_approval", DeepSubmission.stop_requested.is_(False),
            DeepSubmission.lease_token.is_(None), DeepSubmission.lease_until.is_(None),
            DeepSubmission.response_message_id.is_(None), DeepSubmission.encrypted_checkpoint.is_not(None),
            Room.id == session.room_id, Room.kind == "direct", Room.conversation_type == "text", Room.deleted_at.is_(None),
            Message.connection_id == Room.connection_id, Message.platform == "internal",
            Message.direction == "inbound", Message.status == "admitted", Message.deleted_at.is_(None),
            Message.requester_user_id == session.requester_user_id,
        ))
    if parked is None:
        return None
    return {
        "room": str(session.room_id), "workspace": "", "requester": session.requester_user_id,
        "submission": str(submission_id),
    }


async def _python_authorization_dispatch(agent_id: int, context: str) -> bool:
    try:
        session_id, _ = _context_ids(context)
    except ValueError:
        return False
    query = select(DeepSession.id).where(
        DeepSession.id == session_id, DeepSession.agent_id == agent_id, _python_deep_session(),
    )
    return (await get_db().scalar(query)) is not None


async def _wake_authorization_context(agent_id: int, context: str) -> bool:
    try:
        session_id, submission_id = _context_ids(context)
    except ValueError:
        return False
    if submission_id is None:
        return False
    async with get_db_session() as db:
        row = (await db.execute(select(DeepSubmission, DeepSession.room_id).join(DeepSession).where(
            DeepSubmission.id == submission_id, DeepSubmission.session_id == session_id,
            DeepSession.agent_id == agent_id, DeepSession.driver_code == "claude_embedded",
            _python_deep_session(),
        ).with_for_update(of=DeepSubmission))).one_or_none()
        if row is None:
            # Rust scans committed decision statuses and does not rely on the
            # Python outbox wake marker.
            return True
        item, room_id = row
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
    rows = (await db.execute(select(
        DeepSubmission, activity_exists, DeepSession.driver_code, DeepSession.requester_user_id,
        DeepSession.control_credential.is_not(None),
    )
        .join(DeepSession, DeepSession.id == DeepSubmission.session_id)
        .where(DeepSession.room_id == room_id)
        .order_by(DeepSubmission.created_at.desc(), DeepSubmission.id.desc()).limit(50))).all()
    submissions = [item for item, _, _, _, _ in rows]
    from app.services.facade import pending_context_approvals

    contexts = {item.id: (f"deep:{item.session_id}" if legacy and driver != "claude_embedded"
                          else _embedded_context(item.session_id, item.id))
                for item, _, driver, _, legacy in rows
                if item.session_id is not None and not item.stop_requested and item.state in ("running", "waiting_approval")}
    approvals = await pending_context_approvals(set(contexts.values()), approver_user_id=viewer_id)
    failures = await read_deep_failures(submissions)
    infos = [DeepSubmissionInfo(
        id=item.id, session_id=item.session_id, message_id=item.message_id,
        response_message_id=item.response_message_id,
        state="running" if item.state == "waiting_approval" else item.state, sequence=item.last_sequence,
        stop_requested=item.stop_requested, has_activity=has_activity,
        approvals=approvals.get(contexts.get(item.id, ""), []),
        failure=failures.get(item.id),
        can_fork=driver == "claude_embedded" and owner == viewer_id and item.state == "completed"
            and item.response_message_id is not None,
        can_steer=driver == "claude_embedded" and owner == viewer_id and item.state == "running"
            and not item.stop_requested and not approvals.get(contexts.get(item.id, "")),
    ) for item, has_activity, driver, owner, _ in reversed(rows) if item.session_id is not None]
    return DeepRoomInfo(enabled=bool(enabled), submissions=infos)


def _forkable_replies(room_id: UUID, actor: int) -> Select[tuple[UUID]]:
    return select(DeepSubmission.id).join(DeepSession, DeepSubmission.session_id == DeepSession.id).where(
        DeepSession.room_id == room_id, DeepSession.requester_user_id == actor,
        DeepSession.driver_code == "claude_embedded", DeepSubmission.state == "completed",
        DeepSubmission.response_message_id.is_not(None),
    )


async def forkable_deep_replies(room_id: UUID, actor: int, submission_ids: Collection[UUID]) -> set[UUID]:
    if not submission_ids:
        return set()
    return set(await get_db().scalars(_forkable_replies(room_id, actor).where(DeepSubmission.id.in_(submission_ids))))


async def fork_deep_submission(room_id: UUID, submission_id: UUID, actor: int) -> NativeMessengerRoom:
    """Create an independent Deep conversation ending at one completed reply."""
    db = get_db()
    if not await has_chat_room_access(actor, room_id):
        raise LookupError("Deep response unavailable.")
    row = (await db.execute(select(DeepSubmission, DeepSession, Message.journal_position, Room.label)
        .select_from(DeepSubmission)
        .join(DeepSession, DeepSubmission.session_id == DeepSession.id)
        .join(Message, DeepSubmission.response_message_id == Message.id)
        .join(Room, DeepSession.room_id == Room.id)
        .where(DeepSubmission.id == submission_id, DeepSubmission.id.in_(_forkable_replies(room_id, actor))))).one_or_none()
    if row is None:
        raise LookupError("Deep response unavailable.")
    source, session, position, label = row
    driver, target = await deep_harness_target(session.agent_id)
    if driver != session.driver_code:
        raise PermissionError("The agent no longer uses Claude Agent.")
    if session.workspace_bound:
        if session.workspace_id is None or _workspace_access is None or _workspace_link is None:
            raise PermissionError("The Deep checkout is no longer available.")
        await _workspace_access(session.workspace_id, actor, room_id, session.agent_id)
    room = await create_internal_room(actor_user_id=actor, agent_id=session.agent_id, label=label, commit=False)
    if room is None:
        raise LookupError("The agent's Chat connection is unavailable.")
    if session.workspace_id is not None and _workspace_link is not None:
        await _workspace_link(session.workspace_id, room.id, session.agent_id)

    reply = aliased(Message)
    completed_position = func.coalesce(reply.journal_position, Message.journal_position)
    prior = list((await db.scalars(select(DeepSubmission)
        .join(Message, DeepSubmission.message_id == Message.id)
        .outerjoin(reply, DeepSubmission.response_message_id == reply.id)
        .where(DeepSubmission.session_id == session.id, DeepSubmission.state.in_(_TERMINAL_STATES),
               completed_position <= position)
        .order_by(completed_position.desc()).limit(50))).all())
    ids = {identity for turn in prior for identity in (turn.message_id, turn.response_message_id) if identity is not None}
    copied = await copy_internal_history(actor, room_id, room.id, ids)
    branch = DeepSession(room_id=room.id, agent_id=session.agent_id, requester_user_id=actor,
                         workspace_id=session.workspace_id, workspace_bound=session.workspace_bound,
                         driver_code=driver, target=target.model_dump(mode="json"),
                         native_history=source.encrypted_native_history, fork_native_source=session.id, fork_pending=True)
    db.add_all([branch, DeepRoomMode(room_id=room.id, enabled=True)])
    await db.flush()
    for turn in reversed(prior):
        response = copied[turn.response_message_id] if turn.response_message_id is not None else None
        copied_id = uuid4()
        db.add(DeepSubmission(id=copied_id, session_id=branch.id, message_id=copied[turn.message_id].id,
                              response_message_id=response.id if response is not None else None, state=turn.state,
                              created_at=turn.created_at))
        if response is not None:
            response.metadata_ = {**response.metadata_, "deep_session": str(branch.id), "deep_submission": str(copied_id)}
    await db.commit()
    return room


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
    if active and session.driver_code == "claude_embedded":
        await invalidate_authorization_context(session.agent_id, _embedded_context(session.id, item.id))
    await _notify(room_id)
    _wake()
    return True


async def _claim() -> tuple[UUID, UUID] | None:
    now = datetime.now(timezone.utc)
    async with get_db_session() as db:
        expired = (await db.execute(select(DeepSubmission, DeepSession).join(DeepSession)
            .where(DeepSubmission.state.in_(("running", "steering")), DeepSubmission.lease_until <= now,
                   _python_deep_session())
            .limit(_MAX_ACTIVE).with_for_update(of=DeepSubmission, skip_locked=True))).all()
        for item, session in expired:
            if response_id := await _delivered_reply(item, session):
                item.state = "completed"
                item.response_message_id = response_id
            else:
                item.state = "waiting_approval" if await _can_restore_approval(item, session) else "interrupted"
            item.lease_until = None
            item.lease_token = None
        running = aliased(DeepSubmission)
        claimed = (await db.execute(select(DeepSubmission, DeepSession.room_id).join(DeepSession)
            .where(DeepSubmission.state == "queued", _python_deep_session(),
                   ~exists(select(running.id).where(running.session_id == DeepSession.id,
                       running.state.in_(("running", "steering", "waiting_approval")))))
            .join(Message, Message.id == DeepSubmission.message_id)
            .order_by(DeepSubmission.redirects_submission_id.is_not(None).desc(), Message.journal_position)
            .limit(1).with_for_update(of=(DeepSession, DeepSubmission), skip_locked=True))).one_or_none()
        if claimed is not None:
            claimed[0].state = "running"
            claimed[0].lease_until = now + _LEASE
            claimed[0].lease_token = uuid4()
        await db.commit()
    for item, session in expired:
        if session.driver_code == "claude_embedded":
            context = _embedded_context(session.id, item.id)
            if item.state == "waiting_approval":
                await _wake_authorization_context(session.agent_id, context)
            elif item.state == "interrupted":
                await invalidate_authorization_context(session.agent_id, context)
        await _notify(session.room_id)
    if claimed is None:
        return None
    return claimed[0].id, claimed[1]


async def _heartbeat(submission_id: UUID, lease_token: UUID) -> Literal["running", "stop", "lost"]:
    async with get_db_session() as db:
        item = await db.scalar(_lock_python_submission(submission_id))
        now = datetime.now(timezone.utc)
        if (item is None or item.state != "running" or item.lease_token != lease_token
                or item.lease_until is None or item.lease_until <= now):
            return "lost"
        item.lease_until = now + _LEASE
        await db.commit()
        return "stop" if item.stop_requested else "running"


def _read_checkpoint(stored: str) -> AgentRunCheckpoint:
    payload = read_checkpoint_payload(stored)
    return AgentRunCheckpoint(
        driver_code=payload["driver_code"], runtime_run_id=payload["runtime_run_id"],
        status=payload["status"], data=payload["data"],
        result=ExecutionResult.model_validate(payload["result"]) if payload.get("result") else None,
    )


async def _can_restore_approval(item: DeepSubmission, session: DeepSession) -> bool:
    if (session.driver_code != "claude_embedded" or item.state != "running" or item.stop_requested
            or not item.encrypted_checkpoint):
        return False
    try:
        checkpoint = await asyncio.to_thread(_read_checkpoint, item.encrypted_checkpoint)
        return (checkpoint.status == "waiting_for_authorization" and checkpoint.driver_code == session.driver_code
                and checkpoint.runtime_run_id == str(item.id) and assess_checkpoint(checkpoint).resumable)
    except Exception as exc:
        logger.warning("Cannot read Deep approval checkpoint for {} ({})", item.id, type(exc).__name__)
        return False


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
    item = await get_db().scalar(_lock_python_submission(submission_id))
    return (item is not None and item.state == "running" and item.lease_token == lease_token
            and not item.stop_requested and item.lease_until is not None and item.lease_until > datetime.now(timezone.utc))


def _lock_python_submission(submission_id: UUID) -> Select[tuple[DeepSubmission]]:
    return (select(DeepSubmission).join(DeepSession)
            .where(DeepSubmission.id == submission_id, _python_deep_session())
            .with_for_update(of=DeepSubmission))


async def _persist(
    submission_id: UUID, room_id: UUID, events: list[tuple[str, dict[str, object]]], *,
    state: DeepState = "running", native_session: str | None = None, response_message_id: UUID | None = None,
    native_history: str | None = None,
    failure: DeepFailureInfo | None = None,
    lease_token: UUID | None = None,
    recover_interrupted: bool = False,
) -> None:
    recovered: tuple[int, str] | None = None
    async with get_db_session() as db:
        item = await db.scalar(_lock_python_submission(submission_id))
        if item is None or item.state in _TERMINAL_STATES or (lease_token is not None and item.lease_token != lease_token):
            return
        if item.stop_requested and (
            state == "waiting_approval" or (state == "failed" and failure is not None and failure.code != "effect_unknown")
        ):
            state, failure = "interrupted", None
        if recover_interrupted and item.session_id is not None:
            origin = await db.get(DeepSession, item.session_id)
            if origin is not None:
                if recovered_reply := await _delivered_reply(item, origin):
                    state, failure = "completed", None
                    response_message_id = recovered_reply
                elif await _can_restore_approval(item, origin):
                    state, failure = "waiting_approval", None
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
                    session.fork_pending = False
                    if state == "completed" and session.driver_code == "claude_embedded":
                        item.encrypted_native_history = session.native_history
        if state in _TERMINAL_STATES:
            item.state = state
            item.lease_until = None
            item.lease_token = None
            item.response_message_id = response_message_id
        elif state == "waiting_approval":
            item.state = state
            item.lease_until = None
            item.lease_token = None
        invalidated: tuple[int, str] | None = None
        if state in {"failed", "interrupted"} and item.session_id is not None:
            origin = await db.get(DeepSession, item.session_id)
            if origin is not None and origin.driver_code == "claude_embedded":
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
        from app.agent.contracts import WorkMessage
        from app.messenger import hydrate_messages

        inputs = {item.id: WorkMessage.from_messenger(item).model_dump(mode="json")
                  for item in await hydrate_messages([source for source, _ in paired])}
    history: list[dict[str, Any]] = []
    for source, reply_id in reversed(paired):
        history.append({**inputs.get(source.id, {}), "text": _deep_input_text(source.text, claude=include_media)[:3000],
                        "sender_is_ai": False})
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
    redirect: asyncio.Event,
) -> None:
    # Keep tool context available across stream yields. Event and heartbeat writes
    # use their own short transactions, so the browser can reconnect mid-stream.
    async with get_db_session() as db:
        row = (await db.execute(select(DeepSubmission, DeepSession, Message).select_from(DeepSubmission)
               .join(DeepSession, DeepSession.id == DeepSubmission.session_id)
               .join(Message, Message.id == DeepSubmission.message_id)
               .where(DeepSubmission.id == submission_id, DeepSubmission.lease_token == lease_token,
                      DeepSubmission.state == "running", _python_deep_session()))).one_or_none()
        if row is None:
            return
        item, session, message = row
        if item.stop_requested:
            await db.commit()
            await _persist(submission_id, room_id, [], state="interrupted", lease_token=lease_token,
                           recover_interrupted=True)
            return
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
        checkout_generation = workspace.pop("console_checkout_generation", None)
        embedded = session.driver_code == "claude_embedded"
        contact_id = message.contact_memory_item_id
        if embedded and contact_id is None:
            # First observations in concurrent rooms may roll back and retry.
            # Keep that transaction separate from the submission and its lease.
            await db.commit()
            try:
                async with get_db_session():
                    contact_id = await observe_contact(
                        owner_agent_id=session.agent_id, messaging_id="internal",
                        user_id=human_external_id(actor), galaris_user_id=actor,
                    )
                message.contact_memory_item_id = contact_id
            except Exception as exc:
                # Optional contact recall cannot prevent a direct harness turn.
                contact_id = None
                logger.warning("Deep contact observation unavailable for {} ({})", submission_id, type(exc).__name__)
        history = (await _history(session.id, session.agent_id, message, include_media=embedded)
                   if embedded or not (session.native_session or session.native_history) else ())
        native_history = None
        if session.native_history:
            try:
                native_history = get_encryption_service().decrypt(session.native_history)
            except InvalidToken:
                if not embedded:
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
            if value.driver_code != session.driver_code or value.runtime_run_id != str(submission_id):
                raise ValueError("The checkpoint belongs to another Deep submission.")
            sealed = await asyncio.to_thread(
                lambda: get_encryption_service().encrypt(canonical_authorization_snapshot(value)),
            )
            async with get_db_session() as checkpoint_db:
                owned = await checkpoint_db.scalar(select(DeepSubmission).where(
                    DeepSubmission.id == submission_id, DeepSubmission.lease_token == lease_token,
                    DeepSubmission.state == "running", DeepSubmission.lease_until > datetime.now(timezone.utc),
                ).with_for_update())
                if owned is None:
                    raise PermissionError("The Deep submission lease was lost.")
                owned.encrypted_checkpoint = sealed

        from app.messenger import deep_message_file_context

        file_ids, file_uris = await deep_message_file_context(message.id)
        resources = tuple({"uri": uri} for uri in dict.fromkeys((*file_uris, *message.resource_uris)))
        objective = _deep_input_text(message.text, claude=session.driver_code == "claude_embedded")
        if not objective.strip() and not resources:
            raise ValueError("A direct harness input requires text or a supported attachment.")
        await db.commit()
        target = _session_target(session)
        control = None
        if target.metadata.get("authorization_enabled") is True and target.metadata.get("galaris_extensions") is True:
            from app.services.facade import issue_deep_runtime_grant

            control = await issue_deep_runtime_grant(session.agent_id, target, session.id, submission_id)
        authority = await _heartbeat(submission_id, lease_token)
        if authority != "running":
            if authority == "stop":
                await _persist(submission_id, room_id, [], state="interrupted", lease_token=lease_token,
                               recover_interrupted=True)
            return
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
            admit_inference=admit_inference if session.driver_code == "claude_embedded" else None,
            resume_checkpoint=checkpoint, save_checkpoint=save_checkpoint if session.driver_code == "claude_embedded" else None,
            tool_lock=tool_lock if session.driver_code == "claude_embedded" else None,
            wait_for_runtime_capacity=wait_for_runtime_capacity,
            topic_id=message.topic_id, contact_memory_item_id=contact_id,
            redirect=redirect,
            fork_from=session.fork_native_source if session.fork_pending else None,
            checkout_generation=checkout_generation,
        )
        incoming: asyncio.Queue[AIMessage | None] = asyncio.Queue(maxsize=_EVENT_BATCH_SIZE)
        final_text = ""
        final_native: str | None = None
        succeeded = False
        waiting = False
        redirected = False
        failure: DeepFailureInfo | None = None
        try:
            async with asyncio.TaskGroup() as stream_work_items:
                publisher = stream_work_items.create_task(_publish_events(submission_id, room_id, lease_token, incoming))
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
                            waiting = (session.driver_code == "claude_embedded"
                                       and event.result.disposition == "waiting_for_authorization")
                            redirected = event.result.metadata.get("deep_redirected") is True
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
            if not sealed or not assess_checkpoint(await asyncio.to_thread(_read_checkpoint, sealed)).resumable:
                raise ValueError("The Claude authorization cannot be paused without a durable continuation.")
            await _persist(submission_id, room_id, [], state="waiting_approval", lease_token=lease_token)
            return
        if redirected:
            await _persist(submission_id, room_id, [], state="interrupted", native_history=completed_history,
                           lease_token=lease_token)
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


def _closed(work: asyncio.Task[None]) -> None:
    _closing.discard(work)
    if not work.cancelled() and (error := work.exception()) is not None:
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


async def _run(submission_id: UUID, room_id: UUID) -> None:
    async with get_db_session() as db:
        token = await db.scalar(select(DeepSubmission.lease_token).join(DeepSession).where(
            DeepSubmission.id == submission_id, DeepSubmission.state == "running", _python_deep_session(),
        ))
    if token is None:
        return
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
    redirect = asyncio.Event()
    work = asyncio.create_task(_send(submission_id, room_id, token, tool_lock, progress, wait_for_runtime_capacity, redirect))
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
                if not redirect.is_set():
                    async with get_db_session() as db:
                        if await db.scalar(select(DeepSubmission.id).where(
                            DeepSubmission.redirects_submission_id == submission_id, DeepSubmission.state == "queued",
                        ).limit(1)):
                            redirect.set()
            except Exception as exc:
                logger.warning("Could not check queued Deep input for {} ({})", submission_id, type(exc).__name__)
        await work
    except asyncio.CancelledError:
        await _cancel_work(work)
        await _persist(submission_id, room_id, [], state="interrupted", lease_token=token, recover_interrupted=True)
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
                work = asyncio.create_task(_run(*work), name=f"deep:{work[0]}")
                _workers.add(work)
                work.add_done_callback(_workers.discard)
        except Exception:
            logger.exception("Deep scheduler could not claim work")
        try:
            await asyncio.wait_for(wakeup.wait(), timeout=2)
        except TimeoutError:
            pass


async def start_deep() -> None:
    global _supervisor, _wakeup
    if not deep_running():
        from app.services.facade import (
            register_authorization_context_guard, register_authorization_dispatch_guard, register_authorization_waker,
        )

        register_authorization_context_guard("deep", _authorization_scope)
        register_authorization_dispatch_guard("deep", _python_authorization_dispatch)
        register_authorization_waker("conversation-deep", _wake_authorization_context)
        _wakeup = asyncio.Event()
        _supervisor = asyncio.create_task(_loop(), name="deep-scheduler")


async def stop_deep() -> None:
    global _supervisor, _wakeup
    work_items = [*_workers, *([_supervisor] if _supervisor is not None else [])]
    for work in work_items:
        work.cancel()
    await asyncio.gather(*work_items, return_exceptions=True)
    if _closing:
        await asyncio.wait(set(_closing), timeout=_CANCEL_WAIT_SECONDS)
    _supervisor = None
    _wakeup = None


def deep_running() -> bool:
    return _supervisor is not None and not _supervisor.done()
