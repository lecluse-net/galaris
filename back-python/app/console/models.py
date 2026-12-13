"""Installation credentials for a Galaris-managed Console helper."""

from uuid import UUID, uuid4

from sqlalchemy import CheckConstraint, ForeignKey, String, Text, UniqueConstraint
from sqlalchemy.orm import Mapped, mapped_column

from core.database import Base


class ConsoleExecCredential(Base):
    __tablename__ = "console_exec_credentials"

    id: Mapped[UUID] = mapped_column(primary_key=True, default=uuid4)
    connection_id: Mapped[int] = mapped_column(ForeignKey("connections.id", ondelete="CASCADE"))
    connection_scope: Mapped[str] = mapped_column(String(64))
    phase: Mapped[str] = mapped_column(String(8))
    encrypted_signing_key: Mapped[str] = mapped_column(Text)
    __table_args__ = (
        CheckConstraint("phase IN ('staged', 'active')", name="ck_console_exec_credential_phase"),
        UniqueConstraint("connection_id", "phase", name="uq_console_exec_credential_phase"),
    )
