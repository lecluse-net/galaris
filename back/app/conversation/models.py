"""Durable conversation rounds, message membership, and lineage."""

from __future__ import annotations

from datetime import datetime
from uuid import UUID, uuid4

from sqlalchemy import (
    Boolean,
    CheckConstraint,
    DateTime,
    ForeignKey,
    Index,
    Integer,
    String,
    Text,
    UniqueConstraint,
    text,
)
from sqlalchemy.dialects.postgresql import JSONB, UUID as PGUUID
from sqlalchemy.orm import Mapped, mapped_column
from sqlalchemy.sql import func

from core.database import Base


class DeepRoomMode(Base):
    __tablename__ = "deep_room_modes"

    room_id: Mapped[UUID] = mapped_column(ForeignKey("messenger_rooms.id", ondelete="CASCADE"), primary_key=True)
    enabled: Mapped[bool] = mapped_column(Boolean, nullable=False)


class DeepSession(Base):
    __tablename__ = "deep_sessions"

    id: Mapped[UUID] = mapped_column(primary_key=True, default=uuid4)
    room_id: Mapped[UUID] = mapped_column(ForeignKey("messenger_rooms.id", ondelete="CASCADE"), index=True)
    agent_id: Mapped[int] = mapped_column(ForeignKey("agents.id", ondelete="CASCADE"), index=True)
    requester_user_id: Mapped[int] = mapped_column(ForeignKey("users.id", ondelete="CASCADE"))
    workspace_id: Mapped[UUID | None] = mapped_column(ForeignKey("code_workspaces.id", ondelete="SET NULL"), index=True)
    workspace_bound: Mapped[bool] = mapped_column(Boolean, default=False, server_default="false")
    driver_code: Mapped[str] = mapped_column(String(100))
    target: Mapped[dict[str, object]] = mapped_column(JSONB)
    native_session: Mapped[str | None] = mapped_column(String(512))
    native_history: Mapped[str | None] = mapped_column(Text)
    # Provenance of the encrypted SDK transcript, independent of source-room retention.
    fork_native_source: Mapped[UUID | None] = mapped_column()
    fork_pending: Mapped[bool] = mapped_column(Boolean, default=False, server_default="false")
    inference_credential: Mapped[str | None] = mapped_column(Text)
    control_credential: Mapped[str | None] = mapped_column(Text)
    control_expires_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), server_default=func.now())
    closed_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))

    __table_args__ = (
        Index("uq_deep_current_room_session", "room_id", unique=True, postgresql_where=text("closed_at IS NULL")),
    )


class DeepSubmission(Base):
    """Receipt for an input handed to a harness. A toggle has no session."""

    __tablename__ = "deep_submissions"

    id: Mapped[UUID] = mapped_column(primary_key=True, default=uuid4)
    session_id: Mapped[UUID | None] = mapped_column(ForeignKey("deep_sessions.id", ondelete="CASCADE"), index=True)
    message_id: Mapped[UUID] = mapped_column(ForeignKey("messenger_messages.id", ondelete="CASCADE"), unique=True)
    response_message_id: Mapped[UUID | None] = mapped_column(ForeignKey("messenger_messages.id", ondelete="SET NULL"))
    state: Mapped[str] = mapped_column(String(20), index=True)
    last_sequence: Mapped[int] = mapped_column(Integer, default=0)
    stop_requested: Mapped[bool] = mapped_column(Boolean, default=False, server_default="false")
    lease_until: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    lease_token: Mapped[UUID | None] = mapped_column(nullable=True)
    inference_admission: Mapped[dict[str, object] | None] = mapped_column(JSONB, nullable=True)
    encrypted_checkpoint: Mapped[str | None] = mapped_column(Text, nullable=True)
    encrypted_native_history: Mapped[str | None] = mapped_column(Text)
    redirects_submission_id: Mapped[UUID | None] = mapped_column(
        ForeignKey("deep_submissions.id", ondelete="SET NULL"), index=True,
    )
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), server_default=func.now())

    __table_args__ = (
        Index("uq_deep_active_submission", "session_id", unique=True, postgresql_where=text("(state)::text = 'running'::text")),
    )


class DeepEvent(Base):
    __tablename__ = "deep_events"

    id: Mapped[UUID] = mapped_column(primary_key=True, default=uuid4)
    submission_id: Mapped[UUID] = mapped_column(ForeignKey("deep_submissions.id", ondelete="CASCADE"))
    sequence: Mapped[int] = mapped_column(Integer)
    kind: Mapped[str] = mapped_column(String(24))
    payload: Mapped[dict[str, object]] = mapped_column(JSONB)

    __table_args__ = (UniqueConstraint("submission_id", "sequence", name="uq_deep_event_sequence"),)


class ConversationDeliveryResolution(Base):
    """An operator's evidence-based resolution; never an instruction to resend."""

    __tablename__ = "conversation_delivery_resolutions"
    id: Mapped[UUID] = mapped_column(PGUUID(as_uuid=True), primary_key=True, default=uuid4)
    round_id: Mapped[UUID] = mapped_column(ForeignKey("conversation_rounds.id", ondelete="CASCADE"), nullable=False, unique=True)
    actor_user_id: Mapped[int | None] = mapped_column(ForeignKey("users.id", ondelete="SET NULL"), nullable=True)
    decision: Mapped[str] = mapped_column(String(20), nullable=False)
    evidence: Mapped[str] = mapped_column(Text, nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False, server_default=func.now())


class ConversationNotificationResolution(Base):
    """One operator decision for one attempt to notify a work item or Process result."""

    __tablename__ = "conversation_notification_resolutions"
    id: Mapped[UUID] = mapped_column(PGUUID(as_uuid=True), primary_key=True, default=uuid4)
    work_link_id: Mapped[UUID | None] = mapped_column(ForeignKey("conversation_work_links.id", ondelete="CASCADE"))
    process_link_id: Mapped[UUID | None] = mapped_column(ForeignKey("conversation_process_links.id", ondelete="CASCADE"))
    attempt_number: Mapped[int] = mapped_column(Integer, nullable=False)
    actor_user_id: Mapped[int | None] = mapped_column(ForeignKey("users.id", ondelete="SET NULL"))
    decision: Mapped[str] = mapped_column(String(20), nullable=False)
    evidence: Mapped[str] = mapped_column(Text, nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False, server_default=func.now())
    __table_args__ = (
        CheckConstraint("(work_link_id IS NULL) <> (process_link_id IS NULL)", name="ck_notification_resolution_target"),
        UniqueConstraint("work_link_id", "attempt_number", name="uq_notification_resolution_work_attempt"),
        UniqueConstraint("process_link_id", "attempt_number", name="uq_notification_resolution_process_attempt"),
    )


class ConversationRound(Base):
    """One durable conversational agent run, independent from its medium."""

    __tablename__ = "conversation_rounds"

    id: Mapped[UUID] = mapped_column(
        PGUUID(as_uuid=True), primary_key=True, default=uuid4
    )
    room_id: Mapped[UUID] = mapped_column(
        PGUUID(as_uuid=True),
        ForeignKey("messenger_rooms.id", ondelete="RESTRICT"),
        nullable=False,
        index=True,
    )
    voice_session_id: Mapped[UUID | None] = mapped_column(
        PGUUID(as_uuid=True),
        ForeignKey("voice_sessions.id", ondelete="CASCADE"),
        nullable=True,
        index=True,
    )
    topic_id: Mapped[UUID | None] = mapped_column(
        PGUUID(as_uuid=True),
        ForeignKey("topics.id", ondelete="SET NULL"),
        nullable=True,
        index=True,
    )
    contact_memory_item_id: Mapped[UUID | None] = mapped_column(
        PGUUID(as_uuid=True),
        ForeignKey("memory_items.id", ondelete="SET NULL"),
        nullable=True,
        index=True,
    )
    requester_user_id: Mapped[int | None] = mapped_column(
        ForeignKey("users.id", ondelete="SET NULL"), nullable=True, index=True
    )
    contact_permission_key: Mapped[str | None] = mapped_column(String(512), nullable=True)
    contact_authorization_pending: Mapped[bool] = mapped_column(Boolean, nullable=False, default=False, server_default="false")
    language: Mapped[str] = mapped_column(
        String(10), nullable=False, default="fr", server_default="fr"
    )
    driver_code: Mapped[str] = mapped_column(String(50), nullable=False, default="internal", server_default="internal")
    status: Mapped[str] = mapped_column(
        String(30), nullable=False, default="FROZEN", server_default="FROZEN", index=True
    )
    execution_result: Mapped[dict[str, object] | None] = mapped_column(
        JSONB, nullable=True
    )
    # Process-only launch permission, bound to the immutable admitted input.
    # Null preserves pre-existing rounds; it is populated only at a new launch.
    process_launch_admission: Mapped[dict[str, object] | None] = mapped_column(JSONB, nullable=True)
    # Conversation-owned input dossiers; no Process exists until their selected inputs are complete.
    process_preparations: Mapped[dict[str, object] | None] = mapped_column(JSONB, nullable=True)
    encrypted_checkpoint: Mapped[str | None] = mapped_column(Text, nullable=True)
    control_action: Mapped[str | None] = mapped_column(String(20), nullable=True)
    response_only: Mapped[bool] = mapped_column(Boolean, nullable=False, default=False, server_default="false")
    sequence: Mapped[int | None] = mapped_column(Integer, nullable=True)
    source_round_id: Mapped[UUID | None] = mapped_column(
        PGUUID(as_uuid=True),
        ForeignKey("conversation_rounds.id", ondelete="SET NULL"),
        nullable=True,
        index=True,
    )
    resolved_by_round_id: Mapped[UUID | None] = mapped_column(
        PGUUID(as_uuid=True),
        ForeignKey("conversation_rounds.id", ondelete="SET NULL"),
        nullable=True,
        index=True,
    )
    effective_objective: Mapped[str | None] = mapped_column(Text, nullable=True)
    delivery_state: Mapped[str] = mapped_column(
        String(30), nullable=False, default="PENDING", server_default="PENDING"
    )
    effect_started: Mapped[bool] = mapped_column(
        Boolean, nullable=False, default=False, server_default="false"
    )
    effect_started_at: Mapped[datetime | None] = mapped_column(
        DateTime(timezone=True), nullable=True
    )
    lease_token: Mapped[UUID | None] = mapped_column(
        PGUUID(as_uuid=True), nullable=True, index=True
    )
    lease_owner: Mapped[str | None] = mapped_column(String(200), nullable=True)
    lease_expires_at: Mapped[datetime | None] = mapped_column(
        DateTime(timezone=True), nullable=True, index=True
    )
    attempt_count: Mapped[int] = mapped_column(
        Integer, nullable=False, default=0, server_default="0"
    )
    last_error: Mapped[str | None] = mapped_column(Text, nullable=True)
    first_text_at: Mapped[datetime | None] = mapped_column(
        DateTime(timezone=True), nullable=True
    )
    first_audio_at: Mapped[datetime | None] = mapped_column(
        DateTime(timezone=True), nullable=True
    )
    interrupted_at: Mapped[datetime | None] = mapped_column(
        DateTime(timezone=True), nullable=True
    )
    created_at: Mapped[datetime] = mapped_column(
        DateTime(timezone=True), nullable=False, server_default=func.now()
    )
    finished_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True), nullable=True)

    __table_args__ = (
        Index(
            "uq_conversation_round_frozen_room",
            "room_id",
            unique=True,
            postgresql_where=text("status = 'FROZEN'"),
        ),
        Index(
            "uq_conversation_round_processing_room",
            "room_id",
            unique=True,
            postgresql_where=text(
                "(status)::text = ANY ((ARRAY["
                "'CLAIMED'::character varying, "
                "'RUNNING'::character varying])::text[])"
            ),
        ),
        UniqueConstraint(
            "voice_session_id",
            "sequence",
            name="uq_conversation_round_voice_session_sequence",
        ),
    )


class ConversationRoundMessage(Base):
    """Ordered input/output membership between a round and canonical messages."""

    __tablename__ = "conversation_round_messages"

    round_id: Mapped[UUID] = mapped_column(
        PGUUID(as_uuid=True),
        ForeignKey("conversation_rounds.id", ondelete="CASCADE"),
        primary_key=True,
    )
    message_id: Mapped[UUID] = mapped_column(
        PGUUID(as_uuid=True),
        ForeignKey("messenger_messages.id", ondelete="CASCADE"),
        primary_key=True,
        index=True,
    )
    role: Mapped[str] = mapped_column(String(10), nullable=False)
    response_sequence: Mapped[int | None] = mapped_column(Integer, nullable=True)
    sequence: Mapped[int] = mapped_column(Integer, nullable=False)
    consumed_at: Mapped[datetime | None] = mapped_column(
        DateTime(timezone=True), nullable=True, index=True
    )

    __table_args__ = (
        CheckConstraint(
            "role IN ('input', 'output')",
            name="ck_conversation_round_message_role",
        ),
        CheckConstraint(
            "sequence > 0",
            name="ck_conversation_round_message_sequence",
        ),
        CheckConstraint(
            "(role = 'input' AND response_sequence IS NULL) OR "
            "(role = 'output' AND response_sequence IS NOT NULL "
            "AND response_sequence > 0)",
            name="ck_conversation_round_message_response",
        ),
        CheckConstraint(
            "role = 'input' OR consumed_at IS NULL",
            name="ck_conversation_round_message_consumed_input",
        ),
        Index(
            "uq_conversation_round_input_sequence",
            "round_id",
            "sequence",
            unique=True,
            postgresql_where=text("role = 'input'"),
        ),
        Index(
            "uq_conversation_round_output_sequence",
            "round_id",
            "response_sequence",
            "sequence",
            unique=True,
            postgresql_where=text("role = 'output'"),
        ),
    )


class ConversationRoundAttempt(Base):
    """Audit record for one round claim."""

    __tablename__ = "conversation_round_attempts"

    id: Mapped[UUID] = mapped_column(
        PGUUID(as_uuid=True), primary_key=True, default=uuid4
    )
    round_id: Mapped[UUID] = mapped_column(
        ForeignKey("conversation_rounds.id", ondelete="CASCADE"), nullable=False, index=True
    )
    attempt_number: Mapped[int] = mapped_column(Integer, nullable=False)
    worker_id: Mapped[str] = mapped_column(String(200), nullable=False)
    lease_token: Mapped[UUID] = mapped_column(
        PGUUID(as_uuid=True), nullable=False, unique=True
    )
    inference_admission: Mapped[dict[str, object] | None] = mapped_column(JSONB, nullable=True)
    status: Mapped[str] = mapped_column(
        String(30), nullable=False, default="CLAIMED", server_default="CLAIMED"
    )
    error: Mapped[str | None] = mapped_column(Text, nullable=True)
    started_at: Mapped[datetime] = mapped_column(
        DateTime(timezone=True), nullable=False, server_default=func.now()
    )
    finished_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True), nullable=True)

    __table_args__ = (
        UniqueConstraint("round_id", "attempt_number", name="uq_conversation_round_attempt"),
    )


class ConversationWorkLink(Base):
    """Idempotent lineage from a round to one background Work."""

    __tablename__ = "conversation_work_links"

    id: Mapped[UUID] = mapped_column(PGUUID(as_uuid=True), primary_key=True, default=uuid4)
    round_id: Mapped[UUID] = mapped_column(
        ForeignKey("conversation_rounds.id", ondelete="CASCADE"), nullable=False, index=True
    )
    work_id: Mapped[UUID] = mapped_column(
        PGUUID(as_uuid=True),
        ForeignKey("work.id", ondelete="CASCADE"),
        nullable=False,
        unique=True,
        index=True,
    )
    action_key: Mapped[str] = mapped_column(String(200), nullable=False)
    notification_state: Mapped[str] = mapped_column(
        String(30), nullable=False, default="IDLE", server_default="IDLE"
    )
    notification_message_id: Mapped[UUID | None] = mapped_column(
        PGUUID(as_uuid=True),
        ForeignKey("messenger_messages.id", ondelete="SET NULL"),
        nullable=True,
        index=True,
    )
    notification_lease_token: Mapped[UUID | None] = mapped_column(
        PGUUID(as_uuid=True), nullable=True, index=True
    )
    notification_lease_expires_at: Mapped[datetime | None] = mapped_column(
        DateTime(timezone=True), nullable=True, index=True
    )
    notification_attempt_count: Mapped[int] = mapped_column(
        Integer, nullable=False, default=0, server_default="0"
    )
    notification_work_attempt_count: Mapped[int | None] = mapped_column(
        Integer, nullable=True
    )
    notification_error: Mapped[str | None] = mapped_column(Text, nullable=True)
    created_at: Mapped[datetime] = mapped_column(
        DateTime(timezone=True), nullable=False, server_default=func.now()
    )

    __table_args__ = (
        UniqueConstraint("round_id", "action_key", name="uq_conversation_work_action"),
    )


class ConversationProcessLink(Base):
    """Idempotent lineage from a round to one business Process run."""

    __tablename__ = "conversation_process_links"

    id: Mapped[UUID] = mapped_column(PGUUID(as_uuid=True), primary_key=True, default=uuid4)
    round_id: Mapped[UUID] = mapped_column(
        ForeignKey("conversation_rounds.id", ondelete="CASCADE"), nullable=False, index=True
    )
    process_run_id: Mapped[UUID] = mapped_column(
        PGUUID(as_uuid=True),
        ForeignKey("process_runs.id", ondelete="CASCADE"),
        nullable=False,
        unique=True,
        index=True,
    )
    action_key: Mapped[str] = mapped_column(String(200), nullable=False)
    notification_state: Mapped[str] = mapped_column(
        String(30), nullable=False, default="PENDING", server_default="PENDING"
    )
    notification_message_id: Mapped[UUID | None] = mapped_column(
        PGUUID(as_uuid=True),
        ForeignKey("messenger_messages.id", ondelete="SET NULL"),
        nullable=True,
        index=True,
    )
    notification_lease_token: Mapped[UUID | None] = mapped_column(
        PGUUID(as_uuid=True), nullable=True, index=True
    )
    notification_lease_expires_at: Mapped[datetime | None] = mapped_column(
        DateTime(timezone=True), nullable=True, index=True
    )
    notification_attempt_count: Mapped[int] = mapped_column(
        Integer, nullable=False, default=0, server_default="0"
    )
    notification_error: Mapped[str | None] = mapped_column(Text, nullable=True)
    created_at: Mapped[datetime] = mapped_column(
        DateTime(timezone=True), nullable=False, server_default=func.now()
    )

    __table_args__ = (
        UniqueConstraint("round_id", "action_key", name="uq_conversation_process_action"),
    )


__all__ = [
    "ConversationProcessLink",
    "ConversationRound",
    "ConversationRoundAttempt",
    "ConversationRoundMessage",
    "ConversationWorkLink",
]
