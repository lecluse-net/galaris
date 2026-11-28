from datetime import datetime, timezone
from typing import Any, Dict, Optional
from uuid import UUID, uuid4
from sqlalchemy import (
    BigInteger,
    Boolean,
    CheckConstraint,
    Computed,
    DateTime,
    ForeignKey,
    Index,
    Integer,
    String,
    Text,
    UniqueConstraint,
    func,
    text as sql_text,
)
from sqlalchemy.dialects.postgresql import JSONB, TSVECTOR
from sqlalchemy.orm import Mapped, mapped_column
from core.database import Base
from core.database.vector import Vector
from .authorization_models import ActionAuthorization as ActionAuthorization, RuntimeRunGrant as RuntimeRunGrant
from .contracts import FileIndexingMode
from .desktop_relay_models import DesktopMcpRelay as DesktopMcpRelay, DesktopMcpRequest as DesktopMcpRequest


class TaskMcpReceipt(Base):
    """Proof of dispatch admission and, when available, acknowledgement."""

    __tablename__ = "service_task_mcp_receipts"
    __table_args__ = (UniqueConstraint("task_id", "operation_uuid"),)

    id: Mapped[UUID] = mapped_column(primary_key=True, default=uuid4)
    task_id: Mapped[UUID] = mapped_column(ForeignKey("tasks.id", ondelete="CASCADE"))
    agent_id: Mapped[int] = mapped_column(ForeignKey("agents.id", ondelete="CASCADE"), index=True)
    operation_uuid: Mapped[UUID] = mapped_column()
    tool_name: Mapped[str] = mapped_column(Text)
    acknowledged: Mapped[bool] = mapped_column(server_default=sql_text("true"))


class Service(Base):
    """Database-backed MCP tool definition and its optional integration configuration."""
    __tablename__ = "services"

    id: Mapped[int] = mapped_column(primary_key=True, index=True)
    code: Mapped[str] = mapped_column(String(100), unique=True, index=True)
    label: Mapped[str] = mapped_column(String(255))
    description: Mapped[str] = mapped_column(Text, default="")
    icon: Mapped[dict[str, str] | None] = mapped_column(JSONB(none_as_null=True), nullable=True)
    catalog: Mapped[dict[str, Any] | None] = mapped_column(JSONB(none_as_null=True), nullable=True)
    capabilities: Mapped[list[str]] = mapped_column(
        JSONB, nullable=False, default=list, server_default=sql_text("'[]'::jsonb")
    )
    # Software-owned policy, never accepted by the Service write schemas.
    can_disable: Mapped[bool] = mapped_column(
        Boolean, nullable=False, default=True, server_default="true"
    )

    mcp_config: Mapped[Optional[Dict[str, Any]]] = mapped_column(JSONB, nullable=True)
    rest_config: Mapped[dict[str, Any] | None] = mapped_column(JSONB, nullable=True)
    file_share_config: Mapped[Optional[Dict[str, Any]]] = mapped_column(JSONB, nullable=True)
    # Compatibility source for DbAdmin backfill only; runtime values use global_params/EAV.
    file_indexing_mode: Mapped[FileIndexingMode] = mapped_column(
        String(20), nullable=False, default="excluded", server_default="excluded"
    )
    messenger_config: Mapped[Optional[Dict[str, Any]]] = mapped_column(JSONB, nullable=True)
    mail_config: Mapped[dict[str, Any] | None] = mapped_column(JSONB(none_as_null=True), nullable=True)
    calendar_config: Mapped[dict[str, Any] | None] = mapped_column(JSONB(none_as_null=True), nullable=True)
    listener_config: Mapped[Optional[Dict[str, Any]]] = mapped_column(JSONB, nullable=True)
    connection_schema: Mapped[Dict[str, Any]] = mapped_column(JSONB, default=dict)
    # Administrator-owned values inherited by every connection.  This column is deliberately
    # separate from ``connection_schema`` because integrated Service synchronization replaces the
    # schema while configured values must survive upgrades and restarts.
    global_params: Mapped[Optional[Dict[str, Any]]] = mapped_column(JSONB, nullable=True)
    task_config: Mapped[Optional[Dict[str, Any]]] = mapped_column(JSONB, nullable=True)
    conversation_tools: Mapped[dict[str, list[str]]] = mapped_column(
        JSONB, nullable=False, default=dict, server_default=sql_text("'{}'::jsonb")
    )

    created_at: Mapped[datetime] = mapped_column(
        DateTime(timezone=True),
        server_default=func.now(),
        default=lambda: datetime.now(timezone.utc),
    )
    updated_at: Mapped[datetime] = mapped_column(
        DateTime(timezone=True),
        server_default=func.now(),
        onupdate=lambda: datetime.now(timezone.utc),
        default=lambda: datetime.now(timezone.utc),
    )
    __table_args__ = (
        CheckConstraint(
            "file_indexing_mode IN ('excluded', 'known_uris', 'recursive')",
            name="ck_services_file_indexing_mode",
        ),
    )


class ToolSearchDocument(Base):
    """Rebuildable, permission-neutral search projection of one MCP definition."""

    __tablename__ = "tool_search_documents"

    id: Mapped[int] = mapped_column(
        BigInteger, primary_key=True, autoincrement=True
    )
    definition_fingerprint: Mapped[str] = mapped_column(
        String(64), nullable=False, unique=True
    )
    runtime: Mapped[str] = mapped_column(String(32), nullable=False)
    name: Mapped[str] = mapped_column(String(255), nullable=False)
    description: Mapped[str] = mapped_column(
        Text, nullable=False, default="", server_default=""
    )
    parameters_json_schema: Mapped[dict[str, Any]] = mapped_column(
        JSONB,
        nullable=False,
        default=dict,
        server_default=sql_text("'{}'::jsonb"),
    )
    search_text: Mapped[str] = mapped_column(
        Text, nullable=False, default="", server_default=""
    )
    search_vector: Mapped[str] = mapped_column(
        TSVECTOR,
        Computed(
            "setweight(to_tsvector('simple'::regconfig, coalesce(name, '')), 'A') || "
            "setweight(to_tsvector('simple'::regconfig, "
            "coalesce(description, '')), 'B') || "
            "setweight(to_tsvector('simple'::regconfig, "
            "coalesce(search_text, '')), 'C')",
            persisted=True,
        ),
        nullable=False,
    )
    model_key: Mapped[str | None] = mapped_column(String(64), nullable=True)
    model_code: Mapped[str | None] = mapped_column(String(100), nullable=True)
    dimensions: Mapped[int | None] = mapped_column(Integer, nullable=True)
    embedding: Mapped[list[float] | None] = mapped_column(Vector(), nullable=True)
    first_seen_at: Mapped[datetime] = mapped_column(
        DateTime(timezone=True), nullable=False, server_default=func.now()
    )
    last_seen_at: Mapped[datetime] = mapped_column(
        DateTime(timezone=True), nullable=False, server_default=func.now()
    )
    updated_at: Mapped[datetime] = mapped_column(
        DateTime(timezone=True),
        nullable=False,
        server_default=func.now(),
        onupdate=func.now(),
    )

    __table_args__ = (
        Index(
            "ix_tool_search_documents_search_vector",
            "search_vector",
            postgresql_using="gin",
        ),
        Index(
            "ix_tool_search_documents_semantic",
            "model_key",
            "dimensions",
            "definition_fingerprint",
        ),
        Index("ix_tool_search_documents_last_seen", "last_seen_at"),
    )
