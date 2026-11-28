from datetime import datetime

from core.util import normalize_html
from pydantic import BaseModel, ConfigDict, Field, computed_field, field_validator, model_validator
from typing import Optional, cast
from uuid import UUID

from .registry import CLAUDE_EMBEDDED_HARNESS

DEFAULT_AGENT_CREATION_DRIVER = CLAUDE_EMBEDDED_HARNESS.code


class ExecutorDriverInfo(BaseModel):
    """Driver metadata exposed to the agent driver selector."""
    name: str
    label_key: str
    available: bool
    manages_runtime: bool
    transport: str = ""
    default_for_creation: bool = False
    enabled: bool = True
    configured: bool = True
    ready: bool = True
    reason: Optional[str] = None
    supports_streaming: bool = True
    supports_cancellation: bool = False
    use_planner: bool = False
    execution_efforts: list[str] = Field(default_factory=lambda: ["standard"])
    uses_llm_calls: bool = False


# Title schemas
class TitleBase(BaseModel):
    label: str
    gender: str = Field(..., pattern="^[MF]$")

class TitleCreate(TitleBase):
    pass

class TitleUpdate(BaseModel):
    label: Optional[str] = None
    gender: Optional[str] = Field(default=None, pattern="^[MF]$")

class Title(TitleBase):
    id: int
    agent_id: None = None

    model_config = ConfigDict(from_attributes=True)

# AgentGroup schemas
class AgentGroupBase(BaseModel):
    name: str
    order: int = 0

class AgentGroupCreate(AgentGroupBase):
    pass

class AgentGroupUpdate(BaseModel):
    name: Optional[str] = None
    order: Optional[int] = None

class AgentGroup(AgentGroupBase):
    id: int
    agent_id: None = None

    model_config = ConfigDict(from_attributes=True)

# Agent schemas
class AvatarGenerationRequest(BaseModel):
    instructions: str = Field(default="", max_length=4000)


class AgentIdentity(BaseModel):
    title_id: int
    code: str
    first_name: str
    last_name: str
    personality: Optional[str] = None
    job_description: Optional[str] = None
    job_title: Optional[str] = None


class AgentBase(AgentIdentity):
    agent_driver: str = "internal"
    profile_id: Optional[int] = None
    fallback_profile_id: Optional[int] = None
    voice: Optional[str] = Field(default=None, max_length=512)

    @field_validator('agent_driver', mode='before')
    @classmethod
    def default_agent_driver(cls, v: Optional[str]) -> str:
        return v or "internal"

    @field_validator("voice", mode="before")
    @classmethod
    def normalize_voice(cls, value: Optional[str]) -> Optional[str]:
        from .voice import normalize_voice_selection

        return normalize_voice_selection(value)

_STR_NULLABLE = ["personality", "job_description", "job_title"]

class HumanApprovalFields(BaseModel):
    @model_validator(mode="before")
    @classmethod
    def reject_approval_settings(cls, value: object) -> object:
        if isinstance(value, dict) and "group_id" in value:
            raise ValueError("group_id has been removed; use team_ids")
        if isinstance(value, dict) and ("yolo" in value or "authorization_version" in value):
            raise ValueError("Agent approval settings cannot be changed through the Agent API")
        return cast(object, value)


class AgentCreate(AgentBase, HumanApprovalFields):
    agent_driver: str = DEFAULT_AGENT_CREATION_DRIVER
    team_ids: list[int] = Field(default_factory=list[int])
    user_id: Optional[int] = None
    first_name: str = Field(min_length=1, pattern=r"\S")
    last_name: str = ""

    @field_validator("agent_driver", mode="before")
    @classmethod
    def default_agent_driver(cls, v: str | None) -> str:
        return v or DEFAULT_AGENT_CREATION_DRIVER

    @field_validator("last_name", mode="before")
    @classmethod
    def normalize_last_name(cls, value: str | None) -> str:
        return "" if value is None else value

    @field_validator(*_STR_NULLABLE, mode='before')
    @classmethod
    def empty_str_to_none(cls, v: Optional[str]) -> Optional[str]:
        return None if v == '' else v

    @field_validator("personality", "job_description")
    @classmethod
    def validate_editorial_html(cls, value: str | None) -> str | None:
        return normalize_html(value) if value is not None else None


class AgentUpdate(HumanApprovalFields):
    team_ids: list[int] = Field(default_factory=list[int])
    user_id: Optional[int] = None
    title_id: Optional[int] = None
    code: Optional[str] = None
    first_name: Optional[str] = Field(default=None, min_length=1, pattern=r"\S")
    last_name: Optional[str] = None
    personality: Optional[str] = None
    job_description: Optional[str] = None
    job_title: Optional[str] = None
    agent_driver: Optional[str] = None
    profile_id: Optional[int] = None
    fallback_profile_id: Optional[int] = None
    voice: Optional[str] = Field(default=None, max_length=512)

    @field_validator("first_name")
    @classmethod
    def require_first_name_when_provided(cls, value: str | None) -> str:
        if value is None:
            raise ValueError("first_name cannot be null")
        return value

    @field_validator("last_name", mode="before")
    @classmethod
    def normalize_last_name(cls, value: str | None) -> str:
        return "" if value is None else value

    @field_validator(*_STR_NULLABLE, mode='before')
    @classmethod
    def empty_str_to_none(cls, v: Optional[str]) -> Optional[str]:
        return None if v == '' else v

    @field_validator("voice", mode="before")
    @classmethod
    def normalize_voice(cls, value: Optional[str]) -> Optional[str]:
        from .voice import normalize_voice_selection

        return normalize_voice_selection(value)

    @field_validator("user_id")
    @classmethod
    def require_user_id_when_provided(cls, value: Optional[int]) -> int:
        if value is None:
            raise ValueError("user_id cannot be null")
        return value


    @field_validator("personality", "job_description")
    @classmethod
    def validate_editorial_html(cls, value: str | None) -> str | None:
        return normalize_html(value) if value is not None else None


class AgentManagerInfo(BaseModel):
    agent_id: None = None
    id: int
    email: str
    display_name: Optional[str] = None
    is_current_user: bool = False

    model_config = ConfigDict(from_attributes=True)

class LlmProfileInfo(BaseModel):
    """Minimal profile descriptor attached to an agent."""

    id: int
    label: str

    model_config = ConfigDict(from_attributes=True)


class AgentReadIdentity(BaseModel):
    team_ids: list[int] = Field(default_factory=list[int])
    content_profile: str = "rich-text"
    content_profile_version: int = 1
    id: int
    title: Optional[Title] = None
    has_avatar: bool = False
    updated_at: datetime | None = None
    is_owner: bool = False

    @computed_field
    @property
    def agent_id(self) -> int:
        return self.id

    @computed_field
    @property
    def resource_uri(self) -> str:
        return f"galaris://agent/{self.id}"

    @computed_field
    @property
    def avatar_uri(self) -> str | None:
        return f"galaris://agent/{self.id}/avatar" if self.has_avatar else None

    model_config = ConfigDict(from_attributes=True)


class AgentTeamProfile(AgentIdentity, AgentReadIdentity):
    """Presentation fields shared with a member of one of the agent's teams."""


class Agent(AgentBase, AgentReadIdentity):
    task_harness_id: Optional[UUID] = None
    user_id: int
    user: AgentManagerInfo
    memory_item_id: Optional[UUID] = None
    profile: Optional[LlmProfileInfo] = None
    fallback_profile: Optional[LlmProfileInfo] = None

    model_config = ConfigDict(from_attributes=True, arbitrary_types_allowed=True)
