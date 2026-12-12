"""Foreign-key target for Work during coexistence. Rust owns the full schema."""

from sqlalchemy.orm import Mapped, mapped_column

from core.database import Base


class ProjectTask(Base):
    __tablename__ = "project_tasks"

    id: Mapped[int] = mapped_column(primary_key=True)
