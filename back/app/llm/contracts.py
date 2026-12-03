"""Public inputs, lifecycle and events of durable inference."""

from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from typing import Annotated, Any, Literal, TypedDict
from datetime import datetime
from uuid import UUID

from pydantic import BaseModel, ConfigDict, Field, JsonValue, TypeAdapter, field_validator, model_validator

from app.agent.contracts import AIMessage, AIResult
from . import model_usages
from .provider_facade import ReasoningEffort
from .decision_contracts import ChoiceQuestion
from .embedded_runtime import EmbeddedInferenceOrigin, EmbeddedRoundInference, EmbeddedTaskInference
from .profile_route import ProfileFallbackRoute as ProfileFallbackRoute
from .provider_errors import NativeTurnOpeningError as NativeTurnOpeningError
from .provider_errors import ProviderHTTPError as ProviderHTTPError
from .round_attachment_contract import (
    RoundAttachmentGroup as RoundAttachmentGroup,
    RoundAttachmentManifest as RoundAttachmentManifest,
    canonical_round_attachment_uri as canonical_round_attachment_uri,
)
from .task_attachment_contract import (
    TaskAttachmentManifest as TaskAttachmentManifest,
    TaskAttachmentRefGroup as TaskAttachmentRefGroup,
    canonical_task_attachment_uri as canonical_task_attachment_uri,
)


class InferenceProfileSelection(BaseModel):
    """Select the same usage in the primary and fallback profiles."""

    model_config = ConfigDict(extra="forbid")
    model_field: str = model_usages.TEXT_STANDARD
    profile_id: Annotated[int, Field(gt=0, strict=True)] | None = None
    fallback_profile_id: Annotated[int, Field(gt=0, strict=True)] | None = None

    @field_validator("model_field")
    @classmethod
    def validate_usage(cls, value: str) -> str:
        if value not in (*model_usages.TEXT_TIERS, model_usages.DECISION):
            raise ValueError("An LLM activity requires a text tier or the decision usage")
        return value


class InferenceInput(BaseModel):
    llm_id: int
    task_id: UUID | None = None
    agent_id: int | None = None
    prompt: str
    system_prompt: str = ""
    parameters: dict[str, JsonValue] = Field(default_factory=dict)
    request_limit: int | None = Field(default=3, ge=1)
    count_tokens_before_request: bool = True
    purpose: str
    model_field: str | None = None
    reasoning_effort: ReasoningEffort | None = None
    correlation_ref: str | None = None
    agent_run_id: UUID | None = None
    conversation_round_id: UUID | None = None
    process_run_id: UUID | None = None
    deadline_seconds: float | None = Field(default=None, gt=0, le=31_536_000, allow_inf_nan=False)
    profile_fallback: ProfileFallbackRoute | None = None
    profile_fallback_llm_id: int | None = None
    profile_fallback_reasoning_effort: ReasoningEffort | None = None
    profile_fallback_resolved: bool = False
    allow_profile_fallback: bool = True


class TextInferenceRequest(InferenceInput):
    schema_version: Literal["galaris.text-inference-request/v1"] = (
        "galaris.text-inference-request/v1"
    )
    rust_text_wire: bool = False
    rust_text_truncation: bool = Field(default=False, exclude_if=lambda value: not value)




@dataclass(frozen=True)
class RustTaskCreationOutcome:
    status: Literal["awaiting_approval", "denied", "created"]
    receipt: dict[str, str] | None = None


@dataclass(frozen=True)
class RustConversationTaskCreation:
    arguments: dict[str, str]
    invoke: Callable[
        [str, list[dict[str, JsonValue]], AIResult | None], Awaitable[RustTaskCreationOutcome]
    ]
    prepare: Callable[[Callable[[], Awaitable[AIResult]]], Awaitable[AIResult]]


@dataclass(frozen=True)
class RustTaskRead:
    task_uri: str
    definition: dict[str, Any]
    invoke: Callable[[UUID, str, str], Awaitable[dict[str, object]]]


@dataclass(frozen=True)
class RustReadReplay:
    first_call_id: UUID
    provider_call_id: str
    receipt: dict[str, object]


@dataclass(frozen=True)
class RustConversationAnswerReplay:
    inference_id: UUID
    round_attempt_id: UUID


@dataclass(frozen=True)
class TaskObjectiveEvidence:
    source_request: str
    target_context: str
    allowed_references: frozenset[str]
    target_references: frozenset[str]


class TaskObjectiveCandidate(TypedDict):
    output: dict[str, JsonValue]
    decoded_objective_refs: list[str]
    objective_refs: list[str]
    binding_refs: list[list[str]]


type StructuredOutputMode = Literal["tool", "prompted", "text"]


@dataclass(frozen=True)
class StructuredInferenceResult[OutputT]:
    output: OutputT
    cost: float
    messages: list[Any]


@dataclass(frozen=True)
class ToolInferenceResult:
    output: str
    cost: float
    messages: list[Any]
    tool_calls: list[dict[str, Any]]
    first_output_seconds: float | None = None
    first_text_seconds: float | None = None


class StructuredOutputSpec(BaseModel):
    contract: str = Field(min_length=1)
    json_schema: dict[str, JsonValue]
    mode: StructuredOutputMode = "tool"
    context: dict[str, JsonValue] = Field(default_factory=dict)


class StructuredInferenceRequest(InferenceInput):
    schema_version: Literal["galaris.structured-inference-request/v1"] = (
        "galaris.structured-inference-request/v1"
    )
    output: StructuredOutputSpec
    output_retries: int | None = Field(default=None, ge=0)
    rust_transport_llm_ids: tuple[int, ...] = ()
    rust_dispatch: bool = False
    rust_planner: bool = False
    rust_structured_wire: bool = False
    rust_generic_output: bool = False
    rust_responses_truncation: bool = False
    # Keep the persisted admission key from the original Anthropic cohort.
    rust_anthropic_chat_stop: bool = Field(default=False, exclude_if=lambda value: not value)
    rust_groq_serial_output: bool = Field(default=False, exclude_if=lambda value: not value)


class ProtocolInferenceRequest(InferenceInput):
    schema_version: Literal[
        "galaris.protocol-inference-request/v1", "galaris.task-attachment-inference-request/v1",
        "galaris.round-attachment-inference-request/v1",
    ] = "galaris.protocol-inference-request/v1"
    protocol: Literal["chat", "responses", "compact"]
    body: dict[str, JsonValue]
    task_attempt_id: UUID | None = None
    embedded_origin: EmbeddedInferenceOrigin | None = None
    deep_session_id: UUID | None = None
    sdk_request: bool = False
    rust_transport: bool = False
    rust_chat_stream: bool = False
    native_chat_thinking_tags: tuple[str, str] | None = None
    rust_chat_gateway: bool = False
    rust_structured_turn: bool = False
    structured_thinking_tags: tuple[str, str] | None = None
    managed_runtime_request: bool = False
    unwrap_deferred_tools: bool = False
    preserve_message_history: bool = False
    retain_image_preview: bool = True
    force_reasoning_effort: bool = False
    request_timeout: dict[str, float | None] | None = None
    task_attachments: TaskAttachmentManifest | None = None
    round_attachments: RoundAttachmentManifest | None = None

    @model_validator(mode="after")
    def check_attachment_authority(self) -> "ProtocolInferenceRequest":
        self.require_task_attachment_binding()
        self.require_round_attachment_binding()
        return self

    def require_round_attachment_binding(self) -> None:
        versioned = self.schema_version == "galaris.round-attachment-inference-request/v1"
        if self.round_attachments is None and not versioned:
            return
        origin = self.embedded_origin
        route = self.profile_fallback
        secondary = (isinstance(origin, EmbeddedRoundInference) and route is not None
                     and route.from_llm_id == origin.model_id and bool(route.reason))
        if (not versioned or self.round_attachments is None or self.task_attachments is not None
                or not isinstance(origin, EmbeddedRoundInference) or origin.audio or self.protocol == "compact"
                or self.sdk_request or not self.rust_transport or self.body.get("stream") is not True
                or self.allow_profile_fallback or not self.profile_fallback_resolved
                or self.agent_id != origin.agent_id or (self.llm_id != origin.model_id and not secondary)
                or self.agent_run_id != origin.run_id or origin.run_id != origin.round_id
                or self.conversation_round_id != origin.round_id or self.correlation_ref != origin.correlation_ref
                or self.purpose != origin.purpose or self.task_id is not None or self.task_attempt_id is not None
                or self.process_run_id is not None or self.deep_session_id is not None):
            raise ValueError("An attachment manifest requires a bound native Chat round inference.")

    def require_task_attachment_binding(self) -> None:
        versioned = self.schema_version == "galaris.task-attachment-inference-request/v1"
        if self.task_attachments is None and not versioned:
            return
        origin = self.embedded_origin
        route = self.profile_fallback
        secondary = (isinstance(origin, EmbeddedTaskInference) and route is not None
                     and route.from_llm_id == origin.model_id and bool(route.reason))
        if (not versioned or self.task_attachments is None or not self.task_attachments.groups
                or not isinstance(origin, EmbeddedTaskInference) or self.protocol == "compact"
                or self.sdk_request or not self.rust_transport or self.body.get("stream") is not True
                or self.allow_profile_fallback or not self.profile_fallback_resolved
                or self.agent_id != origin.agent_id or (self.llm_id != origin.model_id and not secondary)
                or self.task_id != origin.task_id or self.task_attempt_id != origin.attempt_id
                or self.agent_run_id != origin.run_id or self.purpose != origin.purpose
                or self.conversation_round_id is not None or self.process_run_id is not None
                or self.deep_session_id is not None):
            raise ValueError("An attachment manifest requires a bound native Task inference.")


class DecisionInferenceRequest(InferenceInput):
    schema_version: Literal["galaris.decision-inference-request/v1"] = "galaris.decision-inference-request/v1"
    questions: dict[str, ChoiceQuestion] = Field(min_length=1)
    fallback_llm_id: int | None = None
    fallback_decision_llm_id: int | None = None
    allow_text_fallback: bool = True
    timeout_seconds: float | None = Field(default=None, gt=0, allow_inf_nan=False)
    model_bindings: dict[str, str] = Field(default_factory=dict)


InferenceRequest = Annotated[
    TextInferenceRequest | StructuredInferenceRequest | ProtocolInferenceRequest | DecisionInferenceRequest,
    Field(discriminator="schema_version")
]
InferenceRequestAdapter: TypeAdapter[InferenceRequest] = TypeAdapter(InferenceRequest)


class InferenceEvent(BaseModel):
    schema_version: Literal["galaris.inference-event/v1"] = "galaris.inference-event/v1"
    call_id: UUID
    sequence: int = Field(ge=1)
    kind: Literal["message", "result"]
    message: AIMessage | None = None
    result: AIResult | None = None

    @model_validator(mode="after")
    def consistent_payload(self) -> "InferenceEvent":
        if self.kind == "message":
            if self.message is None or self.result is not None:
                raise ValueError("A message event must carry exactly one AIMessage.")
        elif self.result is None or self.message is not None:
            raise ValueError("A terminal event must carry exactly one AIResult.")
        return self


InferenceStatus = Literal[
    "prepared",
    "queued",
    "running",
    "pausing",
    "stopping",
    "paused",
    "stopped",
    "completed",
    "failed",
    "interrupted",
]
InferenceAction = Literal["start", "pause", "stop", "resume", "replay"]


class InferenceAttempt(BaseModel):
    id: UUID
    number: int
    status: InferenceStatus
    call_ids: list[UUID] = Field(default_factory=list[UUID])
    started_at: datetime | None = None
    completed_at: datetime | None = None
    result: AIResult | None = None


class InferenceRead(BaseModel):
    id: UUID
    replay_of_id: UUID | None = None
    request: InferenceRequest
    status: InferenceStatus
    attempts: list[InferenceAttempt]
    cost: float = 0
    revision: int = 1
    deadline_at: datetime | None = None


@dataclass(frozen=True)
class TaskProtocolRejection:
    status_code: int
    call_id: UUID
    cost: float
    result: AIResult


class InferenceCommand(BaseModel):
    id: UUID
    inference_id: UUID
    attempt_id: UUID
    action: InferenceAction
    applied_at: datetime | None = None
    replay_id: UUID | None = None
    expected_revision: int | None = None


class InferenceControlInput(BaseModel):
    action: InferenceAction
    command_id: UUID | None = None
    expected_revision: int | None = Field(default=None, ge=1)


class InferenceRunEvent(BaseModel):
    inference_id: UUID
    attempt_id: UUID
    sequence: int
    kind: Literal["message", "result"]
    call_id: UUID | None = None
    message: AIMessage | None = None
    result: AIResult | None = None
