"""Persistent models for business processes and their runs."""

from __future__ import annotations

from datetime import datetime
from typing import Any, Optional, TypedDict
from uuid import UUID, uuid4

from sqlalchemy import (
    DateTime,
    CheckConstraint,
    BigInteger,
    ForeignKey,
    Index,
    Integer,
    String,
    Text,
    UniqueConstraint,
    func,
    select,
    text as sql_text,
)
from sqlalchemy.dialects.postgresql import JSONB, UUID as PGUUID
from sqlalchemy.orm import Mapped, mapped_column
from sqlalchemy.sql.selectable import ScalarSelect

from core.database import Base, HistoryMixin
from app.share import Shareable


class ProcessDefinition(Shareable, HistoryMixin, Base):
    __share_kind__ = "process"
    __tablename__ = "process_definitions"

    id: Mapped[int] = mapped_column(primary_key=True)
    agent_id: Mapped[Optional[int]] = mapped_column(
        ForeignKey("agents.id", ondelete="SET NULL"), nullable=True, index=True
    )
    service_id: Mapped[int] = mapped_column(
        ForeignKey("services.id", ondelete="RESTRICT"), nullable=False, index=True
    )
    engine_process_id: Mapped[str] = mapped_column(
        String(255), nullable=False, index=True
    )
    label: Mapped[str] = mapped_column(String(255), nullable=False)
    description: Mapped[Optional[str]] = mapped_column(Text, nullable=True)
    code: Mapped[str | None] = mapped_column(String(255), unique=True, nullable=True)
    document_id: Mapped[UUID | None] = mapped_column(
        PGUUID(as_uuid=True), ForeignKey("documents.id", ondelete="RESTRICT"), unique=True, nullable=True
    )
    # The old Document FK is a migration source only; native definitions own BPMN.
    bpmn_xml: Mapped[str | None] = mapped_column(Text, nullable=True, deferred=True)
    revision: Mapped[int] = mapped_column(Integer, default=1, server_default="1")
    lock_version: Mapped[int] = mapped_column(Integer, default=1, server_default="1")
    owner_user_id: Mapped[int | None] = mapped_column(ForeignKey("users.id"), index=True)
    legacy_global_access: Mapped[int] = mapped_column("global_access", Integer, default=0, server_default="0")
    legacy_group_access: Mapped[int] = mapped_column("group_access", Integer, default=0, server_default="0")
    archived: Mapped[bool] = mapped_column(default=False, server_default="false")

    __table_args__ = (
        *Shareable.share_constraints("process_definitions", "process"),
        CheckConstraint("bpmn_xml IS NULL OR (code IS NOT NULL AND document_id IS NULL)", name="ck_process_definition_native_storage"),
        CheckConstraint("agent_id IS NULL OR owner_user_id IS NULL", name="ck_process_definition_exclusive_owner"),
        CheckConstraint("revision > 0 AND lock_version > 0", name="ck_process_definition_versions"),
        CheckConstraint("global_access IN (0,1,2) AND group_access IN (0,1,2)", name="ck_process_definition_access"),
        Index(
            "uq_process_definitions_active_engine_process",
            "service_id",
            "engine_process_id",
            unique=True,
            postgresql_where=sql_text("deleted_at IS NULL"),
        ),
    )


class ProcessDefinitionGrant(Base):
    __tablename__ = "process_definition_grants"
    id: Mapped[int] = mapped_column(primary_key=True)
    process_id: Mapped[int] = mapped_column(ForeignKey("process_definitions.id", ondelete="CASCADE"), index=True)
    agent_id: Mapped[int | None] = mapped_column(ForeignKey("agents.id", ondelete="CASCADE"), index=True)
    user_id: Mapped[int | None] = mapped_column(ForeignKey("users.id", ondelete="CASCADE"), index=True)
    team_id: Mapped[int | None] = mapped_column(ForeignKey("agent_groups.id", ondelete="CASCADE"), index=True)
    can_write: Mapped[bool] = mapped_column(default=False, server_default="false")
    __table_args__ = (
        CheckConstraint("num_nonnulls(agent_id, user_id, team_id) = 1", name="ck_process_definition_grant_principal"),
        UniqueConstraint("process_id", "agent_id"), UniqueConstraint("process_id", "user_id"),
        UniqueConstraint("process_id", "team_id"),
    )


class BpmnSources(TypedDict):
    location: str
    imports: dict[str, str]


class ProcessDefinitionRevision(Base):
    __tablename__ = "process_definition_revisions"
    id: Mapped[UUID] = mapped_column(PGUUID(as_uuid=True), primary_key=True, default=uuid4)
    process_id: Mapped[int] = mapped_column(ForeignKey("process_definitions.id", ondelete="CASCADE"), index=True)
    revision: Mapped[int] = mapped_column(Integer)
    bpmn_xml: Mapped[str] = mapped_column(Text, deferred=True)
    bpmn_sources: Mapped[BpmnSources | None] = mapped_column(JSONB(none_as_null=True), deferred=True)
    author_agent_id: Mapped[int | None] = mapped_column(ForeignKey("agents.id", ondelete="SET NULL"))
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), server_default=func.now())
    __table_args__ = (UniqueConstraint("process_id", "revision"),)

    @classmethod
    def current_sources(cls) -> ScalarSelect[BpmnSources | None]:
        return select(cls.bpmn_sources).where(
            cls.process_id == ProcessDefinition.id, cls.revision == ProcessDefinition.revision,
        ).correlate(ProcessDefinition).scalar_subquery()


class ProcessParallelStartGroup(Base):
    """Incomplete set of trigger receipts for one candidate process instance."""

    __tablename__ = "process_parallel_start_groups"
    id: Mapped[UUID] = mapped_column(PGUUID(as_uuid=True), primary_key=True, default=uuid4)
    process_id: Mapped[int] = mapped_column(ForeignKey("process_definitions.id", ondelete="CASCADE"))
    revision: Mapped[int] = mapped_column(Integer)
    node_key: Mapped[str] = mapped_column(String(255))
    scope_key: Mapped[str] = mapped_column(String(64))
    received_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), server_default=func.clock_timestamp())
    receipts: Mapped[dict[str, Any]] = mapped_column(JSONB)
    correlation: Mapped[dict[str, Any]] = mapped_column(JSONB)
    __table_args__ = (Index("ix_process_parallel_start_groups_scope", "process_id", "revision",
        "node_key", "scope_key", "received_at", "id"),)


class ProcessRun(HistoryMixin, Base):
    __tablename__ = "process_runs"

    id: Mapped[UUID] = mapped_column(
        PGUUID(as_uuid=True), primary_key=True, default=uuid4
    )
    process_id: Mapped[int] = mapped_column(
        ForeignKey("process_definitions.id"), nullable=False, index=True
    )
    data: Mapped[dict[str, Any]] = mapped_column(
        JSONB, nullable=False, default=dict, server_default=sql_text("'{}'::jsonb")
    )
    data_revision: Mapped[int] = mapped_column(Integer, default=1, server_default="1")
    # Audit data is opt-in even at the ORM boundary: ordinary run reads never fetch it.
    input_provenance: Mapped[dict[str, Any]] = mapped_column(
        JSONB, nullable=False, default=dict, server_default=sql_text("'{}'::jsonb"),
        deferred=True, deferred_raiseload=True,
    )
    parent_run_id: Mapped[UUID | None] = mapped_column(
        PGUUID(as_uuid=True), ForeignKey("process_runs.id", ondelete="RESTRICT"), nullable=True, index=True
    )
    root_run_id: Mapped[UUID | None] = mapped_column(
        PGUUID(as_uuid=True), ForeignKey("process_runs.id", ondelete="RESTRICT"), nullable=True, index=True
    )
    caller_node_attempt_id: Mapped[UUID | None] = mapped_column(
        PGUUID(as_uuid=True), ForeignKey("process_node_attempts.id", ondelete="RESTRICT"), nullable=True, index=True
    )
    launcher_agent_id: Mapped[int] = mapped_column(
        ForeignKey("agents.id"), nullable=False, index=True
    )
    requester_user_id: Mapped[int | None] = mapped_column(ForeignKey("users.id"), nullable=True, index=True)
    task_id: Mapped[Optional[UUID]] = mapped_column(
        PGUUID(as_uuid=True), ForeignKey("tasks.id", ondelete="SET NULL"), nullable=True, index=True
    )
    await_task_id: Mapped[Optional[UUID]] = mapped_column(
        PGUUID(as_uuid=True), ForeignKey("tasks.id", ondelete="SET NULL"), nullable=True, index=True
    )
    launch_snapshot: Mapped[dict[str, Any]] = mapped_column(
        JSONB, nullable=False, default=dict, server_default=sql_text("'{}'::jsonb")
    )
    engine_code: Mapped[str] = mapped_column(String(50), nullable=False, index=True)
    engine_run_id: Mapped[Optional[str]] = mapped_column(String(255), nullable=True, index=True)
    correlation_id: Mapped[str] = mapped_column(String(255), nullable=False, unique=True, index=True)
    idempotency_key: Mapped[Optional[str]] = mapped_column(String(255), nullable=True)
    content_fingerprint: Mapped[Optional[str]] = mapped_column(String(64), nullable=True, index=True)
    callback_token: Mapped[str] = mapped_column(String(64), nullable=False, index=True)
    status: Mapped[str] = mapped_column(
        String(30), nullable=False, default="queued", server_default="queued", index=True
    )
    input: Mapped[dict[str, Any]] = mapped_column(
        JSONB, nullable=False, default=dict, server_default=sql_text("'{}'::jsonb")
    )
    output: Mapped[Optional[dict[str, Any]]] = mapped_column(JSONB, nullable=True)
    engine_metadata: Mapped[dict[str, Any]] = mapped_column(
        JSONB, nullable=False, default=dict, server_default=sql_text("'{}'::jsonb")
    )
    execution_state: Mapped[dict[str, Any]] = mapped_column(
        JSONB, nullable=False, default=dict, server_default=sql_text("'{}'::jsonb")
    )
    raw_snapshot: Mapped[Optional[dict[str, Any]]] = mapped_column(JSONB, nullable=True)
    analysis: Mapped[Optional[dict[str, Any]]] = mapped_column(JSONB, nullable=True)
    error_code: Mapped[Optional[str]] = mapped_column(String(100), nullable=True)
    error_message: Mapped[Optional[str]] = mapped_column(Text, nullable=True)
    started_at: Mapped[Optional[datetime]] = mapped_column(DateTime(timezone=True), nullable=True)
    finished_at: Mapped[Optional[datetime]] = mapped_column(DateTime(timezone=True), nullable=True)
    await_resolved_at: Mapped[Optional[datetime]] = mapped_column(DateTime(timezone=True), nullable=True)

    __table_args__ = (
        CheckConstraint("jsonb_typeof(data) = 'object' AND data_revision > 0", name="ck_process_run_data"),
        Index(
            "uq_process_runs_engine_execution",
            "engine_code",
            "engine_run_id",
            unique=True,
            postgresql_where=sql_text("engine_run_id IS NOT NULL"),
        ),
        Index(
            "uq_process_runs_explicit_idempotency",
            "launcher_agent_id",
            "process_id",
            "idempotency_key",
            unique=True,
            postgresql_where=sql_text("idempotency_key IS NOT NULL"),
        ),
    )


class ProcessRunFile(HistoryMixin, Base):
    """Run-owned manifest; managed bytes remain in core.storage, external URIs stay external."""

    __tablename__ = "process_run_files"
    id: Mapped[UUID] = mapped_column(PGUUID(as_uuid=True), primary_key=True, default=uuid4)
    run_id: Mapped[UUID] = mapped_column(ForeignKey("process_runs.id", ondelete="CASCADE"), index=True)
    file_id: Mapped[UUID | None] = mapped_column(ForeignKey("files.id", ondelete="RESTRICT"), index=True)
    uri: Mapped[str] = mapped_column(Text)
    name: Mapped[str | None] = mapped_column(String(512))
    description: Mapped[str | None] = mapped_column(Text)
    origin_uri: Mapped[str | None] = mapped_column(Text)
    position: Mapped[int] = mapped_column(Integer, default=0, server_default="0")
    __table_args__ = (Index("uq_process_run_files_uri", "run_id", "uri", unique=True,
        postgresql_where=sql_text("deleted_at IS NULL")),)


class ProcessRunEvent(Base):
    __tablename__ = "process_run_events"

    id: Mapped[int] = mapped_column(primary_key=True)
    run_id: Mapped[UUID] = mapped_column(
        PGUUID(as_uuid=True), ForeignKey("process_runs.id", ondelete="CASCADE"), nullable=False, index=True
    )
    event_id: Mapped[Optional[str]] = mapped_column(String(255), nullable=True)
    source: Mapped[str] = mapped_column(String(50), nullable=False)
    event_type: Mapped[str] = mapped_column(String(100), nullable=False, index=True)
    payload: Mapped[dict[str, Any]] = mapped_column(
        JSONB, nullable=False, default=dict, server_default=sql_text("'{}'::jsonb")
    )
    created_at: Mapped[datetime] = mapped_column(
        DateTime(timezone=True), nullable=False, server_default=func.now()
    )

    __table_args__ = (
        Index("uq_process_run_events_event", "run_id", "event_id", unique=True),
    )


class ProcessStartJob(Base):
    __tablename__ = "process_start_jobs"

    id: Mapped[int] = mapped_column(primary_key=True)
    run_id: Mapped[UUID] = mapped_column(
        PGUUID(as_uuid=True), ForeignKey("process_runs.id", ondelete="CASCADE"),
        nullable=False, unique=True, index=True,
    )
    status: Mapped[str] = mapped_column(
        String(20), nullable=False, default="pending", server_default="pending", index=True
    )
    attempts: Mapped[int] = mapped_column(Integer, nullable=False, default=0, server_default="0")
    available_at: Mapped[datetime] = mapped_column(
        DateTime(timezone=True), nullable=False, server_default=func.now(), index=True
    )
    locked_at: Mapped[Optional[datetime]] = mapped_column(DateTime(timezone=True), nullable=True)
    created_at: Mapped[datetime] = mapped_column(
        DateTime(timezone=True), nullable=False, server_default=func.now()
    )


class ProcessNodeRun(Base):
    """One durable occurrence, including branches and loop iterations."""

    __tablename__ = "process_node_runs"
    id: Mapped[UUID] = mapped_column(PGUUID(as_uuid=True), primary_key=True, default=uuid4)
    run_id: Mapped[UUID] = mapped_column(ForeignKey("process_runs.id", ondelete="CASCADE"), index=True)
    node_key: Mapped[str] = mapped_column(String(255))
    occurrence: Mapped[str] = mapped_column(Text)
    admission_order: Mapped[int] = mapped_column(BigInteger, default=0, server_default="0")
    status: Mapped[str] = mapped_column(String(30), default="ready", server_default="ready", index=True)
    context: Mapped[dict[str, Any]] = mapped_column(JSONB, default=dict, server_default=sql_text("'{}'::jsonb"))
    output: Mapped[dict[str, Any] | None] = mapped_column(JSONB)
    started_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    finished_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    __table_args__ = (Index("uq_process_node_occurrence", "run_id", "occurrence", unique=True),)

    @property
    def stopping(self) -> bool:
        return self.status in {"cancelling", "cancelled"}


class ProcessVariableChange(Base):
    """A value accepted into a run or one of its activity scopes."""

    __tablename__ = "process_variable_changes"
    __table_args__ = (Index("ix_process_variable_changes_history", "run_id", "name", "id"),)
    id: Mapped[int] = mapped_column(BigInteger, primary_key=True)
    run_id: Mapped[UUID] = mapped_column(ForeignKey("process_runs.id", ondelete="CASCADE"))
    occurrence_id: Mapped[UUID | None] = mapped_column(ForeignKey("process_node_runs.id", ondelete="CASCADE"), index=True)
    name: Mapped[str] = mapped_column(Text)
    origin: Mapped[str] = mapped_column(String(16))
    previous: Mapped[Any] = mapped_column(JSONB(none_as_null=True), nullable=True)
    value: Mapped[Any] = mapped_column(JSONB(none_as_null=True), nullable=True)
    at: Mapped[datetime] = mapped_column(DateTime(timezone=True), server_default=func.now())


class ProcessMessageDispatch(Base):
    """Delivery of one BPMN Message Flow for one source occurrence."""

    __tablename__ = "process_message_dispatches"
    id: Mapped[UUID] = mapped_column(PGUUID(as_uuid=True), primary_key=True, default=uuid4)
    source_occurrence_id: Mapped[UUID] = mapped_column(ForeignKey("process_node_runs.id", ondelete="CASCADE"), index=True)
    flow_key: Mapped[str] = mapped_column(Text)
    route: Mapped[dict[str, Any]] = mapped_column(JSONB)
    payload: Mapped[dict[str, Any] | None] = mapped_column(JSONB(none_as_null=True))
    correlation: Mapped[str | None] = mapped_column(String(500))
    attempts: Mapped[int] = mapped_column(Integer, default=0, server_default="0")
    available_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), server_default=func.now())
    delivered_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    target_occurrence_id: Mapped[UUID | None] = mapped_column(
        ForeignKey("process_node_runs.id", ondelete="SET NULL"), index=True)
    target_run_id: Mapped[UUID | None] = mapped_column(ForeignKey("process_runs.id", ondelete="SET NULL"), index=True)
    __table_args__ = (
        UniqueConstraint("source_occurrence_id", "flow_key"),
        Index("ix_process_message_dispatches_pending", "available_at", "id",
            postgresql_where=sql_text("delivered_at IS NULL")),
    )


class ProcessSignalDelivery(Base):
    """Durable delivery to a specific occurrence that was waiting at emission."""

    __tablename__ = "process_signal_deliveries"
    id: Mapped[UUID] = mapped_column(PGUUID(as_uuid=True), primary_key=True, default=uuid4)
    source_occurrence_id: Mapped[UUID] = mapped_column(ForeignKey("process_node_runs.id", ondelete="CASCADE"), index=True)
    emission_index: Mapped[int] = mapped_column(Integer, server_default=sql_text("0"))
    target_occurrence_id: Mapped[UUID] = mapped_column(ForeignKey("process_node_runs.id", ondelete="CASCADE"), index=True)
    target_node_key: Mapped[str] = mapped_column(String(255))
    target_scope_key: Mapped[str | None] = mapped_column(Text)
    reference: Mapped[dict[str, str]] = mapped_column(JSONB)
    payload: Mapped[dict[str, Any] | None] = mapped_column(JSONB(none_as_null=True))
    emitted_at: Mapped[datetime] = mapped_column(DateTime(timezone=True))
    settled_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    accepted: Mapped[bool | None] = mapped_column()
    __table_args__ = (
        UniqueConstraint("source_occurrence_id", "emission_index", "target_occurrence_id", "target_node_key"),
        Index("ix_process_signal_deliveries_pending", "emitted_at", "id", postgresql_where=sql_text("settled_at IS NULL")),
    )


class ProcessSignalStartDelivery(Base):
    """One emission addressed to a top-level BPMN Signal Start subscription."""

    __tablename__ = "process_signal_start_deliveries"
    id: Mapped[UUID] = mapped_column(PGUUID(as_uuid=True), primary_key=True, default=uuid4)
    source_occurrence_id: Mapped[UUID] = mapped_column(ForeignKey("process_node_runs.id", ondelete="CASCADE"), index=True)
    emission_index: Mapped[int] = mapped_column(Integer, server_default=sql_text("0"))
    target_process_id: Mapped[int] = mapped_column(ForeignKey("process_definitions.id", ondelete="CASCADE"), index=True)
    target_node_key: Mapped[str] = mapped_column(String(255))
    reference: Mapped[dict[str, str]] = mapped_column(JSONB)
    payload: Mapped[dict[str, Any] | None] = mapped_column(JSONB(none_as_null=True))
    emitted_at: Mapped[datetime] = mapped_column(DateTime(timezone=True))
    settled_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    target_run_id: Mapped[UUID | None] = mapped_column(ForeignKey("process_runs.id", ondelete="SET NULL"), index=True)
    __table_args__ = (
        UniqueConstraint("source_occurrence_id", "emission_index", "target_process_id", "target_node_key"),
        Index("ix_process_signal_start_deliveries_pending", "emitted_at", "id", postgresql_where=sql_text("settled_at IS NULL")),
    )


class ProcessNodeAttempt(Base):
    __tablename__ = "process_node_attempts"
    id: Mapped[UUID] = mapped_column(PGUUID(as_uuid=True), primary_key=True, default=uuid4)
    node_run_id: Mapped[UUID] = mapped_column(ForeignKey("process_node_runs.id", ondelete="CASCADE"), index=True)
    number: Mapped[int] = mapped_column(Integer, default=1)
    status: Mapped[str] = mapped_column(String(30), default="intent", server_default="intent")
    task_id: Mapped[UUID | None] = mapped_column(ForeignKey("tasks.id", ondelete="RESTRICT"), nullable=True)
    child_run_id: Mapped[UUID | None] = mapped_column(ForeignKey("process_runs.id", ondelete="RESTRICT"), nullable=True)
    prompt: Mapped[str | None] = mapped_column(Text)
    input: Mapped[dict[str, Any]] = mapped_column(JSONB, default=dict, server_default=sql_text("'{}'::jsonb"))
    receipt: Mapped[dict[str, Any] | None] = mapped_column(JSONB)
    error: Mapped[str | None] = mapped_column(Text)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), server_default=func.now())
    finished_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    __table_args__ = (Index("uq_process_node_attempt_number", "node_run_id", "number", unique=True),)
