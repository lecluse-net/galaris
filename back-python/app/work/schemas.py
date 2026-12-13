from core.util import normalize_html
from pydantic import BaseModel, ConfigDict, Field, computed_field, field_serializer, field_validator, model_validator
from typing import Optional, List, Any, Dict, Literal, cast
from uuid import UUID
from datetime import datetime
from .models import WorkStatus
from app.agent import objective_blocker
from app.agent.contracts import WorkMessage
from app.agent.contracts import ExecutionEffort, ForcedRoute, ReasoningEffort
from .trace_projection import project_tool_payload

CoordinationType = Literal["await_reply"]


class WorkBudget(BaseModel):
    """Optional admission limits; recorded usage and reservations are estimates."""

    enabled: bool
    scope: Literal["work_tree", "goal"]
    provider_hard_cap: bool = False
    recorded_tokens: int
    recorded_cost: float
    active_phases: int
    reserved_tokens: int
    reserved_cost: float
    elapsed_seconds: float
    max_tokens: int | None
    max_cost: float | None
    max_seconds: float | None
    remaining_tokens: int | None
    remaining_cost: float | None
    remaining_seconds: float | None
    observed_at: datetime

AWAIT_KEY = "awaiting_reply"
RESOLVED_BY_KEY = "resolved_by_work_id"


def work_outcome(status: WorkStatus, data: dict[str, Any] | None) -> str:
    if (data or {}).get("plan_skipped") is True:
        return "SKIPPED"
    if status == WorkStatus.SUCCESS and objective_blocker(data):
        return "BLOCKED"
    return status.value


# Work schemas

class WorkBase(BaseModel):
    """Base work schema."""
    label: str = Field(..., max_length=400)
    objective: Optional[str] = None
    status: WorkStatus = WorkStatus.CREATE
    paused: bool = False
    ai: bool = False
    feedback: Optional[str] = None
    cost: float = Field(default=0.0, ge=0.0)
    effort: ExecutionEffort = "standard"
    forced_route: Optional[ForcedRoute] = None
    forced_effort: Optional[ExecutionEffort] = None
    reasoning_effort_override: Optional[ReasoningEffort] = None
    auto_approve: bool = False
    agent_id: Optional[int] = None
    goal_id: Optional[UUID] = None
    requester_agent_id: Optional[int] = None
    messenger_connection_id: Optional[int] = Field(default=None, gt=0)
    message_platform: Optional[str] = Field(default=None, max_length=100)
    message_group_id: Optional[str] = Field(default=None, max_length=512)
    dispatch_result: Optional[Dict[str, Any]] = None
    execution_result: Optional[Dict[str, Any]] = None
    data: Optional[Dict[str, Any]] = None
    messages: Optional[List[WorkMessage]] = None
    parent_id: Optional[UUID] = None
    source_work_id: Optional[UUID] = None
    plan: Optional[Dict[str, Any]] = None


class WorkCreate(WorkBase):
    """Work creation schema."""
    topic_id: Optional[UUID] = None
    project_task_uri: str | None = None

    @field_validator("project_task_uri")
    @classmethod
    def validate_project_uri(cls, value: str | None) -> str | None:
        if value is not None:
            from .project import project_task_number
            project_task_number(value)
        return value

    @field_validator("auto_approve")
    @classmethod
    def reject_legacy_auto_approval(cls, value: bool) -> bool:
        if value:
            raise ValueError("Work auto-approval is retired; configure function permissions instead")
        return False


    @field_validator("objective")
    @classmethod
    def validate_editorial_html(cls, value: str | None) -> str | None:
        return normalize_html(value) if value is not None else None


class WorkUpdate(BaseModel):
    """Fields a human may edit through the generic API.

    Phases, pauses, traces, costs, links, and checkpoints are controlled exclusively by
    explicit commands and internal engine services.
    """

    model_config = ConfigDict(extra="forbid")

    expected_revision: int = Field(ge=1)
    label: Optional[str] = Field(default=None, max_length=400)
    objective: Optional[str] = None
    forced_route: Optional[ForcedRoute] = None
    forced_effort: Optional[ExecutionEffort] = None
    reasoning_effort_override: Optional[ReasoningEffort] = None
    agent_id: Optional[int] = None
    topic_id: Optional[UUID] = None


    @field_validator("objective")
    @classmethod
    def validate_editorial_html(cls, value: str | None) -> str | None:
        return normalize_html(value) if value is not None else None


class WorkCommand(BaseModel):
    """Shared precondition for explicit mutating commands."""

    model_config = ConfigDict(extra="forbid")

    expected_revision: int = Field(ge=1)


class Work(WorkBase):
    objective_media_type: str = "text/html"
    content_profile: str = "rich-text"
    content_profile_version: int = 1
    """Complete work API response schema."""
    id: UUID
    messenger_message_id: Optional[UUID] = None
    requester_user_id: Optional[int] = None
    topic_id: Optional[UUID] = None
    contact_memory_item_id: Optional[UUID] = None
    revision: int = 1
    created_at: Optional[datetime] = None
    created_by: Optional[int] = None
    updated_at: Optional[datetime] = None
    updated_by: Optional[int] = None
    deleted_at: Optional[datetime] = None
    deleted_by: Optional[int] = None
    coordination_type: Optional[CoordinationType] = None
    is_coordination: bool = False
    execution_expected: bool = True
    resolved_by_work_id: Optional[UUID] = None

    model_config = ConfigDict(from_attributes=True)

    @computed_field
    @property
    def outcome(self) -> str:
        return work_outcome(self.status, self.data)

    @field_serializer("execution_result")
    def serialize_execution_result(self, value: Dict[str, Any] | None) -> Dict[str, Any] | None:
        if value is None or not isinstance(value.get("messages"), list):
            return value
        result = dict(value)
        messages: list[Any] = []
        for raw in value["messages"]:
            if not isinstance(raw, dict):
                messages.append(raw)
                continue
            message: Dict[str, Any] = dict(cast(Dict[str, Any], raw))
            for field in ("tool_arguments", "tool_result"):
                payload: object = message.get(field)
                if isinstance(payload, dict):
                    message[field] = project_tool_payload(cast(Dict[str, Any], payload), limit=None)
            messages.append(message)
        result["messages"] = messages
        return result


    @field_validator("revision", mode="before")
    @classmethod
    def default_unpersisted_revision(cls, value: Any) -> int:
        """Transient ORM objects in tests have not received their SQL default yet."""
        return int(value or 1)

    @model_validator(mode="after")
    def derive_coordination_fields(self) -> "Work":
        data = self.data if isinstance(self.data, dict) else {}
        if isinstance(data.get(AWAIT_KEY), dict):
            self.coordination_type = "await_reply"
            self.is_coordination = True
            self.execution_expected = False
            raw_resolved_by = data.get(RESOLVED_BY_KEY)
            if raw_resolved_by:
                try:
                    self.resolved_by_work_id = UUID(str(raw_resolved_by))
                except (TypeError, ValueError):
                    self.resolved_by_work_id = None
        return self


class WorkOverview(BaseModel):
    """Status totals for every work matching the current list filters."""

    running: int = 0
    completed: int = 0
    paused: int = 0
    errors: int = 0


class WorkPage(BaseModel):
    """Paginated work-list response."""
    items: List[Work]
    total: int
    summary: WorkOverview


class WorkWithAssignments(Work):
    """Work schema with assignments."""
    pass

    model_config = ConfigDict(from_attributes=True)


class WorkFull(Work):
    """Complete work schema with flat relationships and no nested tree."""

    model_config = ConfigDict(from_attributes=True)


class WorkChildSummary(BaseModel):
    """Fields used to navigate child work items and display their current state."""

    id: UUID
    revision: int
    label: str
    objective: str | None
    status: WorkStatus
    paused: bool
    cost: float
    updated_at: datetime | None
    data: dict[str, Any]

    @computed_field
    @property
    def outcome(self) -> str:
        return work_outcome(self.status, self.data)
