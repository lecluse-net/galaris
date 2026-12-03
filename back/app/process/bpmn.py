"""BPMN 2.0 XML and the executable Galaris profile, independent of persistence."""

from __future__ import annotations

import json
import re
from collections.abc import Callable, Iterator, Sequence
from datetime import datetime, timezone
from hashlib import sha256
from io import StringIO
from typing import TYPE_CHECKING, Any, Literal, TypeAlias, cast
from xml.etree import ElementTree as ET

from pydantic import BaseModel, ConfigDict, Field, ValidationError, model_validator
from core.util import normalize_html, visible_text

from .bpmn_call_io import (
    CallData, CallVariable, IOSpecification, read_call_data, read_io_specification,
    write_call_data, write_io_specification,
)
from .bpmn_event_data import (
    XSD, AssociationMapping, EventDataBinding, EventExpression, EventItem, EventProperty, read_association_mapping,
    read_event_data, read_event_item, read_formal_expression, write_event_data, write_formal_expression,
)
from .bpmn_global_tasks import GlobalTask, HumanPerformer, read_global_task, read_human_performer, write_global_task, write_human_performer
from .bpmn_schema import validate_bpmn_schema
from .bpmn_timers import parse_cycle, parse_duration, parse_timer_date
from .bpmn_xpath import association_variables, compile_xpath
from .code_capabilities import capabilities
from .expressions import parse_expression
from .values import Variable, validate_declarations, normalize_patch, normalize_reply
from .wait_events import BpmnEventReference, EventSettings, LoopReturn, MessageDefinition, MessageReference, ProcessSignal, SignalDefinition, SignalReference, TimerSettings, WAIT_KINDS

if TYPE_CHECKING:
    from .bpmn_imports import BpmnDeclarations
    from .models import BpmnSources

BPMN = "http://www.omg.org/spec/BPMN/20100524/MODEL"
GALARIS = "https://galaris.ai/bpmn/v1"
DI = "http://www.omg.org/spec/BPMN/20100524/DI"
DC = "http://www.omg.org/spec/DD/20100524/DC"
DD = "http://www.omg.org/spec/DD/20100524/DI"
XSI = "http://www.w3.org/2001/XMLSchema-instance"
XPATH = "http://www.w3.org/1999/XPath"
XPATH_VARIABLE_NAME = r"[A-Za-z_][A-Za-z0-9_.-]*"
MAX_SAFE_CARDINALITY = 2**53 - 1  # Exact integer round trips through the browser's JSON numbers.
for prefix, namespace in (("bpmn", BPMN), ("galaris", GALARIS), ("bpmndi", DI), ("dc", DC), ("di", DD), ("xsi", XSI)):
    ET.register_namespace(prefix, namespace)


DI_EDITOR_LAYOUT = f"{{{GALARIS}}}editorLayout"


class DiagramPoint(BaseModel):
    model_config = ConfigDict(extra="forbid")
    x: float = Field(allow_inf_nan=False)
    y: float = Field(allow_inf_nan=False)


class Flow(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str = Field(pattern=r"^[A-Za-z_][A-Za-z0-9_.-]*$", max_length=255)
    source: str
    target: str
    condition: str | None = None
    compensation_association: bool = Field(default=False, strict=True, exclude_if=lambda value: not value)
    loop_return: LoopReturn | None = Field(default=None, exclude_if=lambda value: value is None)
    foreach_branch: Literal["each", "done"] | None = Field(default=None, exclude_if=lambda value: value is None)
    called_start_event_id: str | None = Field(default=None, pattern=r"^[A-Za-z_][A-Za-z0-9_.-]*$",
        max_length=255, exclude_if=lambda value: value is None)
    waypoints: list[DiagramPoint] | None = Field(default=None, min_length=2, max_length=128,
        exclude_if=lambda value: value is None)


NodeKind: TypeAlias = Literal["start", "end", "task", "human_task", "tool_call", "rest", "code", "python", "program", "call", "if", "inclusive", "complex", "parallel", "subprocess", "for", "while", "foreach", "timer", "event_wait", "message_throw", "send_task", "receive_task", "event_choice", "error_boundary", "timer_boundary", "message_boundary", "event_none", "link_throw", "link_catch", "signal_throw", "signal_catch", "signal_boundary", "escalation_throw", "escalation_boundary", "compensation_throw", "compensation_boundary", "cancel_boundary", "multiple_boundary", "multiple_throw"]
PYTHON_ACTIVITY_KINDS = frozenset({"code", "python"})
MESSAGE_TASK_KINDS = frozenset({"send_task", "receive_task"})
ACTIVITY_KINDS = frozenset({"task", "human_task", "tool_call", "rest", "program", "call"}) | PYTHON_ACTIVITY_KINDS | MESSAGE_TASK_KINDS
ATTACHED_EVENT_KINDS = frozenset({"timer_boundary", "message_boundary", "signal_boundary", "escalation_boundary", "compensation_boundary", "cancel_boundary", "multiple_boundary"})
BOUNDARY_KINDS = frozenset({"error_boundary", *ATTACHED_EVENT_KINDS})
LINK_KINDS = frozenset({"link_throw", "link_catch"})
PASS_THROUGH_EVENTS = frozenset({"event_none", "escalation_throw", "compensation_throw", *LINK_KINDS})
EMBEDDED_ACTIVITY_TAGS = frozenset({"subProcess", "transaction"})


class ForeachSettings(BaseModel):
    array_variable: str
    item_variable: str


class MultiInstanceOutput(ForeachSettings):
    model_config = ConfigDict(extra="forbid")


class MultiInstanceNotification(BaseModel):
    model_config = ConfigDict(extra="forbid")
    behavior: Literal["One", "None"]
    event: BpmnEventReference | None = Field(default=None, exclude_if=lambda value: value is None)
    signal: SignalDefinition | None = Field(default=None, exclude_if=lambda value: value is None)

    @model_validator(mode="after")
    def validate_payload(self) -> MultiInstanceNotification:
        if (self.event is None) != (self.signal is None):
            raise ValueError("A named multi-instance Signal requires both declarations")
        if self.signal is not None and (item := self.signal.item) is not None and (item.structure != "object" or item.collection):
            raise ValueError("A multi-instance Signal carries an object of instance counters")
        return self


class CompletionSignalBoundary(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str | None = Field(default=None, exclude_if=lambda value: value is None)
    reference: BpmnEventReference | None = Field(default=None, exclude_if=lambda value: value is None)

    @model_validator(mode="after")
    def validate_definition(self) -> CompletionSignalBoundary:
        if self.id is not None and self.reference is not None:
            raise ValueError("A completion Signal boundary uses one event definition")
        return self


class MultiInstanceEventRule(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str | None = Field(default=None, pattern=r"^[A-Za-z_][A-Za-z0-9_.-]*$", max_length=255,
        exclude_if=lambda value: value is None)
    condition: EventExpression
    event_id: str | None = Field(default=None, pattern=r"^[A-Za-z_][A-Za-z0-9_.-]*$", max_length=255,
        exclude_if=lambda value: value is None)
    event_name: str | None = Field(default=None, exclude_if=lambda value: value is None)
    definition_id: str | None = Field(default=None, pattern=r"^[A-Za-z_][A-Za-z0-9_.-]*$", max_length=255,
        exclude_if=lambda value: value is None)
    definition_ref: BpmnEventReference | None = Field(default=None, exclude_if=lambda value: value is None)
    data: EventDataBinding | None = Field(default=None, exclude_if=lambda value: value is None)

    @model_validator(mode="after")
    def validate_event_definition(self) -> MultiInstanceEventRule:
        if self.definition_id is not None and self.definition_ref is not None:
            raise ValueError("The BPMN implicit throw must define or reference its Event Definition")
        return self

    @property
    def xml_ids(self) -> list[str]:
        ids = [value for value in (self.id, self.condition.expression_ref, self.event_id, self.definition_id) if value is not None]
        if self.data is not None:
            properties = {prop.ref for prop in self.data.properties}
            ids.extend(identity for identity in self.data.xml_ids if identity not in properties)
        return ids


class MultiInstanceSignalRule(MultiInstanceEventRule):
    signal: SignalDefinition

    @model_validator(mode="after")
    def validate_signal(self) -> MultiInstanceSignalRule:
        if self.data is not None and self.data.declaration() != self.signal.item:
            raise ValueError("The BPMN implicit throw port must match its Signal declaration")
        return self


class MultiInstanceMessageRule(MultiInstanceEventRule):
    message: MessageDefinition


class BpmnErrorDefinition(BaseModel):
    model_config = ConfigDict(extra="forbid")
    reference: BpmnEventReference
    code: str = Field(pattern=r"^[A-Za-z0-9_.-]{1,100}$")
    name: str | None = None
    item: EventItem | None = Field(default=None, exclude_if=lambda value: value is None)


class BpmnEscalationDefinition(BaseModel):
    model_config = ConfigDict(extra="forbid")
    reference: BpmnEventReference
    code: str | None = Field(default=None, min_length=1)
    name: str | None = None
    item: EventItem | None = Field(default=None, exclude_if=lambda value: value is None)


class EscalationEvent(BaseModel):
    model_config = ConfigDict(extra="forbid")
    escalation: BpmnEscalationDefinition | None = Field(default=None, exclude_if=lambda value: value is None)
    id: str | None = Field(default=None, pattern=r"^[A-Za-z_][A-Za-z0-9_.-]*$", max_length=255,
        exclude_if=lambda value: value is None)
    reference: BpmnEventReference | None = Field(default=None, exclude_if=lambda value: value is None)

    @model_validator(mode="after")
    def validate_reference(self) -> EscalationEvent:
        if self.id is not None and self.reference is not None:
            raise ValueError("A BPMN Escalation Event uses one Event Definition")
        return self

    @property
    def code(self) -> str | None:
        return self.escalation.code if self.escalation is not None else None


class MultiInstanceErrorRule(MultiInstanceEventRule):
    error: BpmnErrorDefinition

    @model_validator(mode="after")
    def validate_error_data(self) -> MultiInstanceErrorRule:
        if self.data is not None:
            raise ValueError("Unsupported Complex behavior Error event data")
        return self


class MultiInstanceEscalationRule(MultiInstanceEventRule):
    escalation: BpmnEscalationDefinition

    @model_validator(mode="after")
    def validate_escalation(self) -> MultiInstanceEscalationRule:
        if self.escalation.code is None:
            raise ValueError("A Complex behavior Escalation requires an escalation code")
        if self.data is not None and (self.escalation.item is None or self.data.contract != self.escalation.item.contract):
            raise ValueError("The BPMN implicit throw port must match its Escalation declaration")
        return self


MultiInstanceRule: TypeAlias = MultiInstanceSignalRule | MultiInstanceMessageRule | MultiInstanceErrorRule | MultiInstanceEscalationRule


class MultiInstanceComplexBehavior(BaseModel):
    model_config = ConfigDict(extra="forbid")
    behavior: Literal["Complex"]
    rules: list[MultiInstanceRule]
    properties: list[CallVariable] = Field(default_factory=lambda: list[CallVariable](), exclude_if=lambda value: not value)


MultiInstanceBehavior: TypeAlias = MultiInstanceNotification | MultiInstanceComplexBehavior


class MultiInstanceOptions(BaseModel):
    model_config = ConfigDict(extra="forbid")
    is_sequential: bool = Field(default=True, strict=True, exclude_if=lambda value: value)
    completion_after: int | None = Field(default=None, strict=True, ge=1, le=MAX_SAFE_CARDINALITY,
        exclude_if=lambda value: value is None)
    completion_condition: EventExpression | None = Field(default=None, exclude_if=lambda value: value is None)
    notification: MultiInstanceBehavior | None = Field(default=None, discriminator="behavior", exclude_if=lambda value: value is None)
    output: MultiInstanceOutput | None = Field(default=None, exclude_if=lambda value: value is None)

    @property
    def xml_ids(self) -> list[str]:
        condition = self.completion_condition
        ids = [condition.expression_ref] if condition is not None and condition.expression_ref is not None else []
        if isinstance(self.notification, MultiInstanceComplexBehavior):
            ids.extend(identity for rule in self.notification.rules for identity in rule.xml_ids)
        return ids


class MultiInstanceCollection(MultiInstanceOptions, ForeachSettings):
    pass


class MultiInstanceCardinality(MultiInstanceOptions):
    cardinality: int = Field(strict=True, ge=0, le=MAX_SAFE_CARDINALITY)


class MultiInstanceVariableCardinality(MultiInstanceOptions):
    count_variable: str = Field(pattern=rf"^{XPATH_VARIABLE_NAME}$", max_length=200)


class MultiInstanceExpressionCardinality(MultiInstanceOptions):
    cardinality_expression: EventExpression
    properties: list[CallVariable] = Field(default_factory=lambda: list[CallVariable](), exclude_if=lambda value: not value)

    @property
    def xml_ids(self) -> list[str]:
        identity = self.cardinality_expression.expression_ref
        return [*super().xml_ids, identity] if identity is not None else super().xml_ids


MultiInstance: TypeAlias = (
    MultiInstanceCollection | MultiInstanceCardinality | MultiInstanceVariableCardinality | MultiInstanceExpressionCardinality
)


class StandardLoop(BaseModel):
    model_config = ConfigDict(extra="forbid", str_strip_whitespace=True)
    condition: str = Field(min_length=1, max_length=4096)
    test_before: bool = Field(default=False, strict=True, exclude_if=lambda value: not value)
    maximum: int | None = Field(default=None, strict=True, ge=0, le=MAX_SAFE_CARDINALITY,
        exclude_if=lambda value: value is None)


class ConditionalGateway(BaseModel):
    model_config = ConfigDict(extra="forbid")
    default_flow: str | None = Field(default=None, exclude_if=lambda value: value is None)


class ExclusiveGateway(ConditionalGateway):
    marker_visible: bool = Field(default=False, strict=True, exclude_if=lambda value: not value)


class ComplexGateway(ConditionalGateway):
    activation: EventExpression | None = Field(default=None, exclude_if=lambda value: value is None)


class Synchronization(BaseModel):
    model_config = ConfigDict(extra="forbid")
    mode: Literal["all", "active", "minimum", "predecessors"]
    minimum: int | None = Field(default=None, strict=True, ge=1, le=MAX_SAFE_CARDINALITY, exclude_if=lambda value: value is None)

    @property
    def gateway_kind(self) -> NodeKind:
        kinds: dict[str, NodeKind] = {"all": "parallel", "active": "inclusive", "minimum": "complex", "predecessors": "complex"}
        return kinds[self.mode]

    def input_groups(self, incoming: list[Flow]) -> list[list[str]]:
        groups: dict[str, list[str]] = {}
        for flow in sorted(incoming, key=lambda item: item.id):
            key = flow.source if self.mode == "predecessors" else flow.id
            groups.setdefault(key, []).append(flow.id)
        return list(groups.values())

    def activation(self, incoming: list[Flow]) -> str:
        groups = self.input_groups(incoming)
        terms = ["number(" + " or ".join(f"${identity} > 0" for identity in group) + ")" for group in groups]
        return " + ".join(terms) + f" >= {self.minimum or len(groups)}"


SYNCHRONIZATION_OUTPUT = "$waitingForStart"
LAUNCHER_ACTOR = "_launching_agent"
MANAGER_ACTOR = "_agent_manager"
CONVERSATION_ACTOR = "_conversation_participant"
RELATIVE_ACTORS = {LAUNCHER_ACTOR: "agent", MANAGER_ACTOR: "human", CONVERSATION_ACTOR: "human"}


class Actor(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str = Field(pattern=r"^[A-Za-z_][A-Za-z0-9_.-]*$", max_length=255)
    name: str = Field(min_length=1, max_length=255)
    kind: Literal["agent", "human"]
    color: Literal["yellow", "orange", "salmon", "red", "fuchsia", "violet", "iris", "blue", "cyan", "green", "gray"] | None = Field(
        default=None, exclude_if=lambda value: value is None)
    agent_id: int | None = Field(default=None, gt=0)
    user_id: int | None = Field(default=None, gt=0)


class CalledElement(BaseModel):
    model_config = ConfigDict(extra="forbid")
    name: str = Field(pattern=r"^[A-Za-z_][A-Za-z0-9_.-]*$", max_length=2048)
    namespace: str | None = Field(default=None, min_length=1, max_length=2048)

    def native_code(self) -> str | None:
        if self.namespace is None:
            return self.name
        if self.namespace == GALARIS and self.name.startswith("Process_"):
            return self.name.removeprefix("Process_") or None
        return None


class QualifiedLinkReference(BaseModel):
    model_config = ConfigDict(extra="forbid", frozen=True)
    namespace: str = Field(min_length=1)
    id: str = Field(min_length=1)


LinkReference = str | QualifiedLinkReference


class LinkDefinition(BaseModel):
    model_config = ConfigDict(extra="forbid")
    name: str = Field(min_length=1)
    id: str | None = Field(default=None, min_length=1, exclude_if=lambda value: value is None)
    sources: list[LinkReference] = Field(default_factory=list[LinkReference], exclude_if=lambda value: not value)
    target: LinkReference | None = Field(default=None, exclude_if=lambda value: value is None)
    shared: bool = Field(default=False, strict=True, exclude_if=lambda value: not value)
    namespace: str | None = Field(default=None, min_length=1, exclude_if=lambda value: value is None)

    @property
    def reference(self) -> LinkReference | None:
        if self.id is not None and self.namespace is not None:
            return QualifiedLinkReference(namespace=self.namespace, id=self.id)
        return self.id


class CompensationEvent(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str | None = None
    reference: BpmnEventReference | None = None
    activity: str | None = None
    wait_for_completion: bool = True


class CancelEvent(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str | None = None
    reference: BpmnEventReference | None = None


class TransactionSettings(BaseModel):
    model_config = ConfigDict(extra="forbid")
    method: str | None = Field(default=None, min_length=1, max_length=2048)


class _EventDefinition(BaseModel):
    model_config = ConfigDict(extra="forbid")
    definition_id: str | None = Field(default=None, pattern=r"^[A-Za-z_][A-Za-z0-9_.-]*$", max_length=255, exclude_if=lambda value: value is None)
    definition_ref: BpmnEventReference | None = Field(default=None, exclude_if=lambda value: value is None)


class _EventAlternative(_EventDefinition):
    data: EventDataBinding | None = Field(default=None, exclude_if=lambda value: value is None)


class MessageEventAlternative(_EventAlternative):
    message: MessageDefinition
    operation_ref: BpmnEventReference | None = Field(default=None, exclude_if=lambda value: value is None)


class SignalEventAlternative(_EventAlternative):
    signal: SignalDefinition


class TimerEventAlternative(_EventDefinition):
    timer: TimerSettings
    data: None = Field(default=None, exclude=True)


class MultipleEndEscalation(_EventAlternative):
    escalation: BpmnEscalationDefinition


class MultipleEndError(_EventAlternative):
    error: BpmnErrorDefinition


class MultipleEndTerminate(_EventAlternative):
    terminate: Literal[True]


class MultipleEndCancel(_EventAlternative):
    cancel: Literal[True]


class MultipleEndCompensation(BaseModel):
    model_config = ConfigDict(extra="forbid")
    compensation: CompensationEvent
    data: None = Field(default=None, exclude=True)

    @property
    def definition_id(self) -> str | None:
        return self.compensation.id

    @property
    def definition_ref(self) -> BpmnEventReference | None:
        return self.compensation.reference


class MultipleLinkResult(BaseModel):
    model_config = ConfigDict(extra="forbid")
    link: LinkDefinition
    data: None = Field(default=None, exclude=True)

    @property
    def definition_id(self) -> str | None:
        return None if self.link.shared else self.link.id

    @property
    def definition_ref(self) -> LinkReference | None:
        return self.link.reference if self.link.shared else None


type MultipleEndResult = (MessageEventAlternative | SignalEventAlternative | MultipleEndEscalation | MultipleEndError
    | MultipleEndTerminate | MultipleEndCancel | MultipleEndCompensation)
type MultipleThrowResult = MessageEventAlternative | SignalEventAlternative | MultipleEndEscalation | MultipleEndCompensation | MultipleLinkResult
type MultipleEventResult = MultipleEndResult | MultipleLinkResult

type MultipleStartTrigger = MessageEventAlternative | SignalEventAlternative | TimerEventAlternative


class Node(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str = Field(pattern=r"^[A-Za-z_][A-Za-z0-9_.-]*$", max_length=255)
    kind: NodeKind
    title: str = ""
    inputs: list[str] = Field(default_factory=list[str])
    outputs: list[str] = Field(default_factory=list[str])
    config: dict[str, Any] = Field(default_factory=dict)
    x: float = Field(default=0, allow_inf_nan=False)
    y: float = Field(default=0, allow_inf_nan=False)
    diagram_width: float | None = Field(default=None, gt=0, le=2000, allow_inf_nan=False,
        exclude_if=lambda value: value is None)
    body: Workflow | None = None
    multi_instance: MultiInstance | None = Field(default=None, exclude_if=lambda value: value is None)
    standard_loop: StandardLoop | None = Field(default=None, exclude_if=lambda value: value is None)
    exclusive_gateway: ExclusiveGateway | None = Field(default=None, exclude_if=lambda value: value is None)
    inclusive_gateway: ConditionalGateway | None = Field(default=None, exclude_if=lambda value: value is None)
    complex_gateway: ComplexGateway | None = Field(default=None, exclude_if=lambda value: value is None)
    synchronization: Synchronization | None = Field(default=None, exclude_if=lambda value: value is None)
    default_flow: str | None = Field(default=None, exclude_if=lambda value: value is None)
    called_element: CalledElement | None = Field(default=None, exclude_if=lambda value: value is None)
    call_data: CallData | None = Field(default=None, exclude_if=lambda value: value is None)
    global_task: GlobalTask | None = Field(default=None, exclude_if=lambda value: value is None)
    human_performer: HumanPerformer | None = Field(default=None, exclude_if=lambda value: value is None)
    message: MessageDefinition | None = Field(default=None, exclude_if=lambda value: value is None)
    signal: SignalDefinition | None = Field(default=None, exclude_if=lambda value: value is None)
    completion_signal: CompletionSignalBoundary | None = Field(default=None, exclude_if=lambda value: value is None)
    message_data: EventDataBinding | None = Field(default=None, exclude_if=lambda value: value is None)
    signal_data: EventDataBinding | None = Field(default=None, exclude_if=lambda value: value is None)
    escalation_data: EventDataBinding | None = Field(default=None, exclude_if=lambda value: value is None)
    link_event: LinkDefinition | None = Field(default=None, exclude_if=lambda value: value is None)
    escalation_event: EscalationEvent | None = Field(default=None, exclude_if=lambda value: value is None)
    compensation_event: CompensationEvent | None = Field(default=None, exclude_if=lambda value: value is None)
    cancel_event: CancelEvent | None = Field(default=None, exclude_if=lambda value: value is None)
    transaction: TransactionSettings | None = Field(default=None, exclude_if=lambda value: value is None)
    is_for_compensation: bool = Field(default=False, strict=True, exclude_if=lambda value: not value)
    end_event: Literal["terminate", "error", "message", "signal", "escalation", "compensation", "cancel", "multiple"] | None = Field(default=None, exclude_if=lambda value: value is None)
    end_results: list[MultipleEndResult] = Field(default_factory=list[MultipleEndResult], exclude_if=lambda value: not value)
    throw_results: list[MultipleThrowResult] = Field(default_factory=list[MultipleThrowResult], exclude_if=lambda value: not value)
    event_subprocess: bool = Field(False, strict=True, exclude_if=lambda value: not value)
    start_event: Literal["error", "timer", "message", "signal", "escalation", "compensation", "multiple"] | None = Field(default=None, exclude_if=lambda value: value is None)
    start_triggers: list[MultipleStartTrigger] = Field(default_factory=list[MultipleStartTrigger], exclude_if=lambda value: not value)
    catch_triggers: list[MultipleStartTrigger] = Field(default_factory=list[MultipleStartTrigger], exclude_if=lambda value: not value)
    parallel_multiple: bool = Field(default=False, strict=True, exclude_if=lambda value: not value)
    start_interrupting: bool = Field(default=True, strict=True, exclude_if=lambda value: value)
    cancel_activity: bool = Field(default=True, strict=True, exclude_if=lambda value: value)
    instantiate: bool = Field(default=False, strict=True, exclude_if=lambda value: not value)
    parallel_event_gateway: bool = Field(default=False, strict=True, exclude_if=lambda value: not value)

    @property
    def synchronizes_inputs(self) -> bool:
        return self.kind == "parallel" and (self.synchronization is not None or self.config.get("join_mode") == "all")

    @property
    def conditional_gateway(self) -> ConditionalGateway | None:
        return self.exclusive_gateway or self.inclusive_gateway or self.complex_gateway

    @property
    def is_activity(self) -> bool:
        return self.kind in ACTIVITY_KINDS or self.body is not None and not self.event_subprocess

    @property
    def message_event(self) -> bool:
        return (self.kind in {"event_wait", "message_throw", "message_boundary"} and not self.catch_triggers
            or self.start_event == "message" or self.end_event == "message")

    @property
    def sends_message(self) -> bool:
        return self.kind in {"send_task", "message_throw"} or self.end_event == "message"

    @property
    def sends_signal(self) -> bool:
        return self.kind == "signal_throw" or self.end_event == "signal"

    @property
    def throws_escalation(self) -> bool:
        return self.kind == "escalation_throw" or self.end_event == "escalation"

    @property
    def throws_compensation(self) -> bool:
        return self.kind == "compensation_throw" or self.end_event == "compensation"

    @property
    def cancels_transaction(self) -> bool:
        return self.end_event == "cancel" or any(isinstance(result, MultipleEndCancel) for result in self.end_results)

    @property
    def compensation_subprocess(self) -> Node | None:
        return self.body.compensation_subprocess if self.body is not None else None

    @property
    def sends_event_data(self) -> bool:
        return self.sends_message or self.sends_signal or self.throws_escalation or bool(self.multiple_results)

    @property
    def multiple_results(self) -> Sequence[MultipleEventResult]:
        return self.end_results or self.throw_results

    @property
    def link_definition(self) -> LinkDefinition | None:
        return self.link_event or next((result.link for result in self.throw_results if isinstance(result, MultipleLinkResult)), None)

    @property
    def throws_link(self) -> bool:
        return self.kind in {"link_throw", "multiple_throw"} and self.link_definition is not None

    @property
    def event_data(self) -> EventDataBinding | None:
        return self.message_data or self.signal_data or self.escalation_data

    @property
    def starts_on_message(self) -> bool:
        return (self.start_event == "message" or self.kind == "receive_task" and self.instantiate
            or any(isinstance(trigger, MessageEventAlternative) for trigger in self.start_triggers))

    def signal_start_trigger(self, reference: SignalReference) -> SignalEventAlternative | None:
        return next((trigger for trigger in self.start_triggers
            if isinstance(trigger, SignalEventAlternative) and trigger.signal.reference == reference), None)

    def message_start_trigger(self, reference: MessageReference | None) -> MessageEventAlternative | None:
        return next((trigger for trigger in self.start_triggers
            if isinstance(trigger, MessageEventAlternative) and trigger.message.reference == reference), None)

    def start_payload_binding(self, signal: ProcessSignal) -> EventDataBinding | None:
        if not self.start_triggers:
            return self.signal_data if signal.signal_ref is not None else self.message_data
        trigger = (self.signal_start_trigger(signal.signal_ref) if signal.signal_ref is not None
            else self.message_start_trigger(signal.message_ref))
        if trigger is None:
            raise ValueError(f"{self.id}: the BPMN event does not match a Start Event trigger")
        return trigger.data

    @property
    def multiple_triggers(self) -> list[MultipleStartTrigger]:
        return self.start_triggers or self.catch_triggers

    def keyed_event_triggers(self) -> Iterator[tuple[str, MultipleStartTrigger]]:
        occurrences: dict[str, int] = {}
        for trigger in self.multiple_triggers:
            identity: list[object]
            if isinstance(trigger, MessageEventAlternative):
                identity = ["message", trigger.message.reference.namespace, trigger.message.reference.id]
            elif isinstance(trigger, SignalEventAlternative):
                identity = ["signal", trigger.signal.reference.namespace, trigger.signal.reference.id]
            elif trigger.definition_ref is not None:
                identity = ["reference", trigger.definition_ref.namespace, trigger.definition_ref.id]
            elif trigger.definition_id is not None:
                identity = ["id", trigger.definition_id]
            else:
                identity = ["settings", trigger.timer.model_dump(mode="json", exclude_none=True)]
            fingerprint = json.dumps(identity, sort_keys=True, separators=(",", ":"))
            # Anonymous or shared triggers can have identical definitions in one event.
            ordinal = occurrences.get(fingerprint, 0)
            occurrences[fingerprint] = ordinal + 1
            key = sha256(f"{ordinal}:{fingerprint}".encode()).hexdigest()
            yield key, trigger

    @property
    def called_process_code(self) -> str | None:
        configured = self.config.get("process_code")
        if isinstance(configured, str) and configured.strip():
            return configured.strip()
        return self.called_element.native_code() if self.called_element is not None else None

    @property
    def direct_call(self) -> bool:
        return self.kind == "call" and self.config.get("direct_call") is True

    @property
    def global_user_task(self) -> GlobalTask | None:
        return self.global_task if self.global_task is not None and self.global_task.kind == "globalUserTask" else None

    @property
    def human_activity(self) -> bool:
        return self.kind == "human_task" or self.global_user_task is not None

    @property
    def automatic_activity(self) -> bool:
        return (self.tool_activity or self.kind in {"rest", "program"} | PYTHON_ACTIVITY_KINDS
            or self.kind == "if" and self.config.get("mode") == "code"
            or self.global_task is not None and self.global_task.kind == "globalScriptTask")

    @property
    def human_instructions(self) -> str:
        if self.config.get("prompt_media_type") == "text/html":
            return visible_text(self.config["prompt"], include_link_targets=True)
        if (task := self.global_user_task) is not None:
            return str(self.config.get("prompt") or task.instructions or task.name or task.id)
        return str(self.config.get("prompt", ""))

    @property
    def global_rule_task(self) -> GlobalTask | None:
        return self.global_task if self.global_task is not None and self.global_task.kind == "globalBusinessRuleTask" else None

    @property
    def tool_activity(self) -> bool:
        return self.kind == "tool_call" or self.global_rule_task is not None

    @property
    def tool_operation(self) -> str | None:
        if (task := self.global_rule_task) is not None:
            return task.rule_operation
        return str(self.config["tool"]) if self.kind == "tool_call" else None

    @model_validator(mode="before")
    @classmethod
    def discard_legacy_data_contracts(cls, value: Any) -> Any:
        if isinstance(value, dict):
            value = dict(cast(dict[str, Any], value))
            raw_config: Any = value.get("config", {})
            if not isinstance(raw_config, dict):
                return value
            config = dict(cast(dict[str, Any], raw_config))
            if config.get("prompt_media_type") == "text/html":
                prompt = config.get("prompt")
                if not isinstance(prompt, str):
                    raise ValueError("HTML instructions must be a string")
                config["prompt"] = normalize_html(prompt)
            if value.get("kind") == "rest" and "tool_code" in config:
                if "service_code" in config and config["service_code"] != config["tool_code"]:
                    raise ValueError("Conflicting REST service references")
                config["service_code"] = config.pop("tool_code")
            if value.get("kind") == "tool_call":
                from app.services.facade import canonical_service_call
                name, _ = canonical_service_call(str(config.get("tool", "")), {})
                config["tool"] = name
                arguments = config.get("tool_arguments")
                if isinstance(arguments, dict) and "$expr" not in arguments:
                    _, config["tool_arguments"] = canonical_service_call(name, cast(dict[str, Any], arguments))
            for key in ("input_schema", "output_schema", "output_mapping", "output", "result_format", "result_condition", "files", "catch", "retry"):
                config.pop(key, None)
            if value.get("kind") not in {"tool_call", "program"}:
                config.pop("input", None)
            value["config"] = config
        return value


class Workflow(BaseModel):
    model_config = ConfigDict(extra="forbid")
    schema_version: Literal["galaris.bpmn/v1", "galaris.bpmn/v2"] = "galaris.bpmn/v1"
    token_semantics: Literal["galaris", "bpmn"] = Field(default="galaris", exclude_if=lambda value: value == "galaris")
    nodes: list[Node]
    flows: list[Flow]
    actors: list[Actor] = Field(default_factory=lambda: list[Actor]())
    execution_agent_id: int | None = Field(default=None, gt=0)
    variables: list[Variable] = Field(default_factory=lambda: list[Variable]())
    io_specification: IOSpecification | None = Field(default=None, exclude_if=lambda value: value is None)
    local_properties: list[CallVariable] = Field(default_factory=list[CallVariable], exclude_if=lambda value: not value)

    @property
    def compensation_subprocess(self) -> Node | None:
        return next((node for node in self.nodes if node.event_subprocess and node.body is not None
            and any(entry.start_event == "compensation" for entry in node.body.nodes)), None)

    @property
    def inputs(self) -> list[str]:
        if self.io_specification is not None:
            return [port.name for port in self.io_specification.inputs]
        return list(dict.fromkeys(name for node in self.nodes if node.kind == "start" for name in node.inputs))

    @inputs.setter
    def inputs(self, names: list[str]) -> None:
        entry = self.select_start_event()
        if entry is None:
            raise ValueError("Declare a Start Event to select process inputs")
        entry.inputs = names

    def select_start_event(self, identity: str | None = None) -> Node | None:
        starts = [node for node in self.nodes if node.kind == "start" and node.start_event is None]
        if identity is not None:
            entry = next((node for node in starts if node.id == identity), None)
            if entry is None:
                raise ValueError(f"Unknown manual Start Event: {identity}")
            return entry
        if len(starts) > 1:
            raise ValueError("Select a Start Event: " + ", ".join(node.id for node in starts))
        if not starts:
            targets = set(self.instantiating_targets())
            on_signal = any(node.start_event == "signal" or node.id in targets and node.signal is not None
                or any(isinstance(trigger, SignalEventAlternative) for trigger in node.start_triggers) for node in self.nodes)
            on_message = any(node.starts_on_message or node.id in targets and node.message is not None for node in self.nodes)
            if on_signal and on_message:
                raise ValueError("This process requires a BPMN Message or Signal to start")
            if on_signal:
                raise ValueError("This process requires a BPMN Signal to start")
            if on_message:
                raise ValueError("This process requires a BPMN Message to start")
        return starts[0] if starts else None

    def signal_starts(self, reference: SignalReference) -> list[Node]:
        candidates = {node.id: node for node in self.nodes if node.signal is not None and node.signal.reference == reference}
        starts = [node for node in self.nodes if (node.start_event == "signal" and node.id in candidates
            or node.signal_start_trigger(reference) is not None)]
        starts.extend(candidates[target] for target in self.instantiating_targets(exclusive=True)
            if target in candidates and candidates[target].kind == "signal_catch")
        return starts

    def signal_start(self, identity: str | None, reference: SignalReference) -> Node:
        start = next((node for node in self.signal_starts(reference) if node.id == identity), None)
        if start is None:
            raise ValueError("The BPMN Signal does not match the selected process entry")
        return start

    def message_start(self, identity: str | None, reference: MessageReference | None) -> Node:
        node = next((entry for entry in self.nodes if entry.id == identity
            and (entry.message is not None and entry.message.reference == reference or entry.message_start_trigger(reference) is not None)), None)
        if node is None or not (node.starts_on_message or self.instantiating_gateway_flow(node) is not None):
            raise ValueError("The BPMN Message does not match the selected process entry")
        return node

    def instantiating_targets(self, *, exclusive: bool = False) -> list[str]:
        gateways = {node.id for node in self.nodes if node.kind == "event_choice" and node.instantiate
            and (not exclusive or not node.parallel_event_gateway)}
        return [flow.target for flow in self.flows if flow.source in gateways]

    def instantiating_gateway_flow(self, target: Node) -> Flow | None:
        incoming = self.incoming(target.id)
        if len(incoming) == 1:
            source = self.node(incoming[0].source)
            if source.kind == "event_choice" and source.instantiate:
                return incoming[0]
        return None

    def inputs_for_start(self, identity: str | None = None) -> list[str]:
        entry = self.select_start_event(identity)
        if self.io_specification is not None:
            return self.inputs
        return entry.inputs if entry is not None else []

    @property
    def outputs(self) -> list[str]:
        if self.io_specification is not None:
            return [port.name for port in self.io_specification.outputs]
        names = [name for node in self.nodes if node.kind == "end" for name in node.outputs]
        for node in self.nodes:
            if node.event_subprocess and node.body is not None:
                names.extend(node.body.outputs)
        return list(dict.fromkeys(names))

    @outputs.setter
    def outputs(self, names: list[str]) -> None:
        for node in self.nodes:
            if node.kind == "end":
                node.outputs = list(names)

    @property
    def typed(self) -> bool:
        return self.schema_version == "galaris.bpmn/v2"

    def synchronizes_all_inputs(self, node: Node) -> bool:
        return node.kind == "parallel" and (self.token_semantics == "bpmn" or node.synchronizes_inputs)

    @model_validator(mode="before")
    @classmethod
    def discard_legacy_data_contracts(cls, value: Any) -> Any:
        if isinstance(value, dict):
            value = dict(cast(dict[str, Any], value))
            # Remove only paths belonging exclusively to retired error handlers.
            # Other disconnected nodes still fail the ordinary graph validation.
            raw_nodes: Any = value.get("nodes", [])
            raw_flows: Any = value.get("flows", [])
            if isinstance(raw_nodes, list) and isinstance(raw_flows, list):
                records = [node.model_dump() if isinstance(node, Node) else node for node in cast(list[Any], raw_nodes)]
                links = [flow.model_dump() if isinstance(flow, Flow) else flow for flow in cast(list[Any], raw_flows)]
                if all(isinstance(node, dict) for node in records) and all(isinstance(flow, dict) for flow in links):
                    nodes = cast(list[dict[str, Any]], records)
                    flows = cast(list[dict[str, Any]], links)
                    targets = {str(node["config"]["catch"]) for node in nodes if isinstance(node.get("config"), dict) and node["config"].get("catch")}
                    if value.get("error_handler"):
                        targets.add(str(value["error_handler"]))
                    def reachable(roots: set[str]) -> set[str]:
                        result = set(roots)
                        pending = list(roots)
                        while pending:
                            source = pending.pop()
                            for flow in flows:
                                target = flow.get("target")
                                if flow.get("source") == source and isinstance(target, str) and target not in result:
                                    result.add(target)
                                    pending.append(target)
                        return result
                    if targets:
                        ordinary = reachable({str(node["id"]) for node in nodes if node.get("kind") == "start" and "id" in node})
                        removed = reachable(targets) - ordinary
                        value["nodes"] = [node for node in nodes if node.get("id") not in removed]
                        value["flows"] = [flow for flow in flows if flow.get("source") not in removed and flow.get("target") not in removed]
            for key in ("input_schema", "output_schema", "files", "error_handler"):
                value.pop(key, None)
        return value

    def outgoing(self, key: str, *, include_loop_returns: bool = True) -> list[Flow]:
        return [flow for flow in self.flows if flow.source == key and (include_loop_returns or flow.loop_return is None)]

    def incoming(self, key: str, *, include_loop_returns: bool = True) -> list[Flow]:
        return [flow for flow in self.flows if flow.target == key and (include_loop_returns or flow.loop_return is None)]

    def link_targets(self) -> dict[str, str]:
        catches = {node.link_event.name: node.id for node in self.nodes
            if node.kind == "link_catch" and node.link_event is not None}
        return {node.id: catches[link.name] for node in self.nodes
            if node.throws_link and (link := node.link_definition) is not None and link.name in catches}

    def compensation_handlers(self) -> dict[str, str]:
        attachments = {flow.target: flow.source for flow in self.flows if self.node(flow.target).kind == "compensation_boundary"}
        return {attachments[flow.source]: flow.target for flow in self.flows if flow.compensation_association}

    def node(self, key: str) -> Node:
        return next(node for node in self.nodes if node.id == key)


_TAGS: dict[str, NodeKind] = {"startEvent": "start", "endEvent": "end", "task": "task", "userTask": "human_task", "serviceTask": "tool_call",
         "sendTask": "send_task", "receiveTask": "receive_task",
         "scriptTask": "program", "callActivity": "call", "exclusiveGateway": "if", "inclusiveGateway": "inclusive",
         "complexGateway": "complex", "parallelGateway": "parallel",
         "intermediateCatchEvent": "timer", "intermediateThrowEvent": "message_throw", "eventBasedGateway": "event_choice", "boundaryEvent": "error_boundary"}
_TAGS_BACK = {**{kind: tag for tag, kind in _TAGS.items()}, "event_wait": "intermediateCatchEvent",
    "foreach": "exclusiveGateway", "timer_boundary": "boundaryEvent", "message_boundary": "boundaryEvent", "multiple_boundary": "boundaryEvent",
    "event_none": "intermediateThrowEvent", "link_throw": "intermediateThrowEvent", "link_catch": "intermediateCatchEvent",
    "multiple_throw": "intermediateThrowEvent",
    "signal_throw": "intermediateThrowEvent", "signal_catch": "intermediateCatchEvent", "signal_boundary": "boundaryEvent",
    "escalation_throw": "intermediateThrowEvent", "escalation_boundary": "boundaryEvent",
    "compensation_throw": "intermediateThrowEvent", "compensation_boundary": "boundaryEvent", "cancel_boundary": "boundaryEvent"}


def decision_activity(node: Node) -> Node:
    """Reuse durable activity execution for an explicitly configured binary IF."""
    mode = node.config.get("mode") if node.kind == "if" else None
    if mode not in ("ai", "code", "human"):
        return node
    kind: NodeKind = "human_task" if mode == "human" else "code" if mode == "code" else "task"
    return node.model_copy(update={"kind": kind,
        "config": {**node.config, **({"dataset_code": True} if mode == "code" else {})}})


def selected_variables(graph: Workflow, names: list[str]) -> list[Variable]:
    registry = {variable.name: variable for variable in graph.variables}
    return [registry[name] for name in names]


def activity_variables(graph: Workflow, node: Node, *, direction: Literal["inputs", "outputs"] = "outputs") -> list[Variable]:
    """A decision is control flow; business variables always belong to the process."""
    if direction == "outputs" and node.config.get("mode") in {"ai", "code", "human"} and graph.node(node.id).kind == "if":
        return [Variable(name="decision", type="bool", nullable=False)]
    return selected_variables(graph, getattr(node, direction))


def human_activity_variables(graph: Workflow, node: Node, *, direction: Literal["inputs", "outputs"] = "outputs") -> list[Variable]:
    if (task := node.global_user_task) is not None:
        spec = task.specification
        ports = (spec.inputs if direction == "inputs" else spec.outputs) if spec is not None else []
        return [Variable(name=port.name, type=port.item.variable_type, nullable=False) for port in ports]
    return activity_variables(graph, node, direction=direction)


def normalize_activity_result(graph: Workflow, node: Node, result: object) -> dict[str, Any]:
    declarations = activity_variables(graph, node)
    output = normalize_patch(declarations, result, path=f"{node.id}.output")
    if graph.node(node.id).kind == "if" and node.config.get("mode"):
        normalize_reply(declarations[:1], {key: value for key, value in output.items() if key == "decision"}, path=f"{node.id}.decision")
    return output


def subprocess_entries(graph: Workflow) -> list[str]:
    starts = [node.id for node in graph.nodes if node.kind == "start"]
    if starts:
        return [*starts, *(node.id for node in graph.nodes if node.instantiate)]
    targets = {flow.target for flow in graph.flows}
    return [node.id for node in graph.nodes if not node.event_subprocess
        and not node.is_for_compensation and node.kind not in {*BOUNDARY_KINDS, "link_catch"} and node.id not in targets]


def _gateway_direction(incoming: int, outgoing: int) -> str:
    if incoming > 1 and outgoing > 1:
        return "Mixed"
    if incoming > 1:
        return "Converging"
    return "Diverging" if outgoing > 1 else "Unspecified"


def _validate_case_when(node: Node, outgoing: list[Flow]) -> None:
    raw: object = node.config["case_when"]
    if node.kind != "if" or node.exclusive_gateway is None or not isinstance(raw, list):
        raise ValueError(f"{node.id}: CASE WHEN requires an exclusive gateway and a list of WHEN outputs")
    cases = cast(list[object], raw)
    if (not cases or any(not isinstance(key, str) or key == "else" or len(key) > 255
                or re.fullmatch(XPATH_VARIABLE_NAME, key) is None for key in cases)
            or len(set(cases)) != len(cases)):
        raise ValueError(f"{node.id}: CASE WHEN requires distinct WHEN output identifiers")
    fallback = node.exclusive_gateway.default_flow
    outgoing_ids = {flow.id for flow in outgoing}
    branches = [flow.id for flow in outgoing if flow.id != fallback]
    if fallback not in outgoing_ids or fallback in cases or not branches:
        raise ValueError(f"{node.id}: CASE WHEN requires a connected WHEN output and a connected ELSE output")
    if branches != [key for key in cases if key in outgoing_ids]:
        raise ValueError(f"{node.id}: connected WHEN outputs must follow the declared CASE WHEN order")


def _validate_flow_xpath(flow: Flow) -> None:
    if flow.condition is None:
        return
    if not flow.condition.strip() or len(flow.condition) > 4096:
        raise ValueError(f"{flow.id}: invalid BPMN XPath condition length")
    compile_xpath(flow.condition)


def _sequence_topology(graph: Workflow) -> tuple[set[str], set[str]]:
    outgoing: dict[str, list[tuple[str, str]]] = {}
    for flow in graph.flows:
        if flow.loop_return is None:
            outgoing.setdefault(flow.source, []).append((flow.id, flow.target))
    for source, target in graph.link_targets().items():
        outgoing.setdefault(source, []).append((source, target))
    visited: set[str] = set()
    active: set[str] = set()
    returns: set[str] = set()
    for entry in subprocess_entries(graph):
        if entry in visited:
            continue
        visited.add(entry)
        active.add(entry)
        stack = [(entry, iter(outgoing.get(entry, [])))]
        while stack:
            key, remaining = stack[-1]
            if (edge := next(remaining, None)) is None:
                active.remove(key)
                stack.pop()
                continue
            identity, target = edge
            if target in active:
                returns.add(identity)
            elif target not in visited:
                visited.add(target)
                active.add(target)
                stack.append((target, iter(outgoing.get(target, []))))
    return visited, returns


def _validate_links(graph: Workflow) -> None:
    catches: dict[str, Node] = {}
    throws: set[str] = set()
    definitions: dict[LinkReference, Node] = {}
    for node in graph.nodes:
        if (node.kind in LINK_KINDS) != (node.link_event is not None):
            raise ValueError(f"{node.id}: a Link definition requires a Link event")
        if sum(isinstance(result, MultipleLinkResult) for result in node.throw_results) > 1:
            raise ValueError(f"{node.id}: a throwing Link can have only one catching event")
        if (link := node.link_definition) is None:
            continue
        incoming = graph.incoming(node.id)
        outgoing = graph.outgoing(node.id)
        if node.throws_link and (not incoming or outgoing):
            raise ValueError(f"{node.id}: a throwing Link requires incoming sequence flow only")
        if node.kind == "link_catch" and (incoming or not outgoing):
            raise ValueError(f"{node.id}: a catching Link requires outgoing sequence flow only")
        if not link.name.strip() or link.shared and link.id is None:
            raise ValueError(f"{node.id}: a Link requires a name and a shared definition requires an identifier")
        if link.namespace is not None and not link.shared:
            raise ValueError(f"{node.id}: an imported Link definition must be shared")
        if (reference := link.reference) is not None:
            definitions[reference] = node
        if node.kind == "link_catch":
            if link.name in catches:
                raise ValueError(f"{node.id}: a Link must have a unique catch event in its process scope")
            catches[link.name] = node
        else:
            throws.add(link.name)
    if throws != catches.keys():
        raise ValueError("Each named Link needs a matching throw and catch in the same process scope")
    for node in graph.nodes:
        if (link := node.link_definition) is None:
            continue
        references = [*link.sources, *([link.target] if link.target is not None else [])]
        if len(set(references)) != len(references) or any(
                (other := definitions.get(reference)) is None or other.throws_link == node.throws_link
                or (definition := other.link_definition) is None or definition.name != link.name for reference in references):
            raise ValueError(f"{node.id}: Link definitions must reference their matching events in the same process scope")


def validate_timer_settings(node_id: str, timer: TimerSettings) -> None:
    if sum(value is not None for value in (timer.delay_seconds, timer.at, timer.date_variable, timer.time_duration,
            timer.time_cycle, timer.timer_expression)) != 1:
        raise ValueError(f"{node_id}: select exactly one deadline, duration or cycle")
    if timer.time_duration is not None:
        parse_duration(timer.time_duration)
    if timer.time_cycle is not None:
        parse_cycle(timer.time_cycle)
    if timer.timer_expression is not None:
        compile_xpath(timer.timer_expression.expression)


def validate_graph(graph: Workflow, _identities: set[str] | None = None,
                   _variables: list[Variable] | None = None, *, _implicit_boundaries: bool = False,
                   _event_body: bool = False, _transaction_body: bool = False, _parent_compensation: dict[str, Node] | None = None,
                   _local_names: set[str] | None = None, _visible_properties: frozenset[str] = frozenset(),
                   _actor_kinds: dict[str, str] | None = None) -> Workflow:
    if graph.typed:
        validate_declarations(graph.variables, path="process.variables")
        if _variables is not None and graph.variables:
            raise ValueError("Inline bodies share the process variables and cannot declare their own")
    elif graph.variables:
        raise ValueError("Data declarations require the galaris.bpmn/v2 profile")
    if _local_names is None:
        _local_names = set()
        children = [graph]
        while children:
            child = children.pop()
            for declaration in child.local_properties:
                name = declaration.binding.variable
                if name in _local_names:
                    raise ValueError(f"BPMN local Properties require distinct variable names: {name}")
                _local_names.add(name)
            children.extend(node.body for node in child.nodes if node.body is not None)
    visible = _visible_properties.union(prop.binding.variable for prop in graph.local_properties)
    registry = {variable.name: variable for variable in (_variables if _variables is not None else graph.variables)
        if variable.name not in _local_names or variable.name in visible}
    if graph.local_properties and (_identities is None or not graph.typed or any(
            (variable := registry.get(prop.binding.variable)) is None or variable.type != prop.binding.item.variable_type
            for prop in graph.local_properties)):
        raise ValueError("BPMN local Properties require matching variable declarations in an embedded scope")
    if spec := graph.io_specification:
        if _variables is not None or not graph.typed or any(
                port.name not in registry or registry[port.name].type != port.item.variable_type
                for port in [*spec.inputs, *spec.outputs]):
            raise ValueError("A BPMN Process interface requires matching declared variables in the root scope")
    for owner in [graph, *graph.nodes]:
        for direction in ("inputs", "outputs"):
            names: list[str] = getattr(owner, direction)
            if len(set(names)) != len(names) or set(names) - registry.keys():
                raise ValueError(f"{getattr(owner, 'id', 'process')}.{direction}: select unique declared process variables")
            if names and not graph.typed:
                raise ValueError("Variable selections require the galaris.bpmn/v2 profile")
        if isinstance(owner, Node):
            behavior = owner.multi_instance.notification if owner.multi_instance is not None else None
            if isinstance(behavior, MultiInstanceComplexBehavior):
                event_properties = [prop for rule in behavior.rules if rule.data is not None for prop in rule.data.properties]
                if (not graph.typed and any(rule.data is not None for rule in behavior.rules)
                        or any(prop.variable not in registry or registry[prop.variable].type != prop.item.variable_type
                            for prop in [*event_properties, *(entry.binding for entry in behavior.properties)])):
                    raise ValueError(f"{owner.id}: Complex behavior data must match its declared process variables")
            if data := owner.call_data:
                if (owner.kind != "call" or not graph.typed or owner.inputs != data.input_variables or owner.outputs != data.output_variables
                        or any(entry.binding.variable not in registry
                            or registry[entry.binding.variable].type != entry.binding.item.variable_type
                            for entry in data.scope_variables)
                        or {"input_mapping", "external_output", "preprocess", "postprocess"} & owner.config.keys()):
                    raise ValueError(f"{owner.id}: BPMN Call Activity associations require matching variables")
                settings = owner.multi_instance
                for loop, binding in ((data.collection_input, settings if isinstance(settings, MultiInstanceCollection) else None),
                                      (data.collection_output, settings.output if settings is not None else None)):
                    if (loop is None) != (binding is None) or (loop is not None and binding is not None and (
                            loop.collection.binding.variable != binding.array_variable or loop.item.name != binding.item_variable
                            or loop.item.name not in registry or registry[loop.item.name].type != loop.item.item.variable_type)):
                        raise ValueError(f"{owner.id}: BPMN Call Activity loop data must agree with its collection ports")
            if task := owner.global_task:
                reference = owner.called_element
                explicit = owner.config.get("process_code")
                if (owner.kind != "call" or reference is None or reference.name != task.id
                        or isinstance(explicit, str) and explicit.strip()
                        or reference.namespace == GALARIS and reference.native_code() is not None
                        or (reference.namespace != task.namespace if reference.namespace is not None else not task.local)
                        or (task.script is not None or task.kind in {"globalUserTask", "globalBusinessRuleTask"}) and not graph.typed):
                    raise ValueError(f"{owner.id}: invalid BPMN Global Task binding")
                supplied = owner.call_data.called_specification if owner.call_data is not None else None
                if (supplied is None) != (task.specification is None) or (
                        supplied is not None and task.specification is not None and not supplied.matches(task.specification)):
                    raise ValueError(f"{owner.id}: the Call Activity I/O specification does not match its Global Task")
                if supplied is None and (owner.inputs or owner.outputs
                        or {"input_mapping", "external_output", "preprocess", "postprocess"} & owner.config.keys()):
                    raise ValueError(f"{owner.id}: Global Task data requires a BPMN I/O specification")
                if task.kind == "globalBusinessRuleTask" and {"tool", "tool_arguments", "external_output_typed"} & owner.config.keys():
                    raise ValueError(f"{owner.id}: BPMN rule engine connections use the declared implementation and ports")
            if owner.human_performer is not None and owner.global_user_task is None:
                raise ValueError(f"{owner.id}: BPMN call Human Performer requires a Global User Task")
            if owner.exclusive_gateway is not None and (owner.kind != "if" or owner.config.get("mode") is not None):
                raise ValueError(f"{owner.id}: BPMN exclusive routing requires an unconfigured gateway")
            if (owner.kind == "inclusive") != (owner.inclusive_gateway is not None):
                raise ValueError(f"{owner.id}: inclusive gateway settings require an inclusive gateway")
            if (owner.kind == "complex") != (owner.complex_gateway is not None):
                raise ValueError(f"{owner.id}: complex gateway settings require a complex gateway")
            if owner.default_flow is not None and not owner.is_activity:
                raise ValueError(f"{owner.id}: only activities can set an activity default flow")
            if owner.event_subprocess and (owner.kind != "subprocess" or owner.body is None):
                raise ValueError(f"{owner.id}: an event subprocess requires an embedded body")
            if owner.transaction is not None and (owner.kind not in {"subprocess", "for"} or owner.body is None or owner.event_subprocess):
                raise ValueError(f"{owner.id}: a BPMN Transaction requires an ordinary embedded body")
            cancel = owner.cancel_event
            if (cancel is not None) != (owner.end_event == "cancel" or owner.kind == "cancel_boundary"):
                raise ValueError(f"{owner.id}: a Cancel Event needs its definition")
            if cancel is not None and (owner.inputs or owner.outputs or cancel.id is not None and cancel.reference is not None):
                raise ValueError(f"{owner.id}: invalid Cancel Event")
            if owner.cancels_transaction and not _transaction_body:
                raise ValueError(f"{owner.id}: a Cancel End Event belongs directly to a Transaction")
            if owner.multiple_triggers or owner.start_event == "multiple" or owner.kind == "multiple_boundary":
                triggers = owner.multiple_triggers
                payload_triggers = [trigger for trigger in triggers if isinstance(trigger, (MessageEventAlternative, SignalEventAlternative))]
                keys = {(isinstance(trigger, SignalEventAlternative),
                    trigger.signal.reference if isinstance(trigger, SignalEventAlternative) else trigger.message.reference)
                    for trigger in payload_triggers}
                shared = [trigger.definition_ref is not None for trigger in triggers]
                bindings = [trigger.data for trigger in payload_triggers if trigger.data is not None]
                multiple_start = (owner.kind == "start" and owner.start_event == "multiple" and not owner.catch_triggers
                    and (_identities is None or _event_body))
                multiple_catch = (owner.kind in {"event_wait", "multiple_boundary"} and bool(owner.catch_triggers) and not owner.start_triggers
                    and owner.start_event is None and owner.message is None and owner.signal is None)
                if (not (multiple_start or multiple_catch) or owner.inputs
                        or len(triggers) < 2 or len(keys) != len(payload_triggers) or shared != sorted(shared)
                        or any(trigger.definition_id is not None and trigger.definition_ref is not None for trigger in triggers)
                        or bindings and len(bindings) != len(payload_triggers)
                        or owner.outputs != list(dict.fromkeys(binding.variable for binding in bindings))):
                    raise ValueError(f"{owner.id}: invalid BPMN Multiple Catch Event definitions or output bindings")
                for trigger in triggers:
                    if isinstance(trigger, TimerEventAlternative):
                        validate_timer_settings(owner.id, trigger.timer)
                        if multiple_start and not _event_body:
                            raise ValueError(f"{owner.id}: Timer process starts are unsupported")
                    elif ((binding := trigger.data) is not None and (not graph.typed or len(binding.properties) != 1
                            or (variable := registry.get(binding.properties[0].variable)) is None
                            or variable.type != binding.properties[0].item.variable_type
                            or isinstance(trigger, SignalEventAlternative) and binding.declaration() != trigger.signal.item)):
                        raise ValueError(f"{owner.id}: invalid BPMN Multiple Catch Event data association")
            if owner.parallel_multiple and not owner.multiple_triggers:
                raise ValueError(f"{owner.id}: parallelMultiple requires a Multiple Catch Event")
            if owner.start_event == "error" and (not _event_body or owner.kind != "start"):
                raise ValueError(f"{owner.id}: an Error Start Event requires an event subprocess")
            if owner.start_event == "escalation" and (not _event_body or owner.kind != "start" or owner.inputs):
                raise ValueError(f"{owner.id}: an Escalation Start Event requires an event subprocess without inputs")
            if owner.start_event == "timer" and (owner.kind != "start" or not _event_body):
                raise ValueError(f"{owner.id}: Timer process starts are unsupported outside an event subprocess")
            if owner.start_event == "message" and (owner.kind != "start" or _identities is not None and not _event_body
                    or not _event_body and owner.inputs):
                raise ValueError(f"{owner.id}: a Message Start Event requires a process or an event subprocess")
            if owner.instantiate and (owner.kind not in {"receive_task", "event_choice"} or _identities is not None
                    or owner.inputs or owner.multi_instance is not None or owner.standard_loop is not None):
                raise ValueError(f"{owner.id}: only a top-level Receive Task or Event-Based Gateway without inputs or loops can instantiate the process")
            if owner.parallel_event_gateway and (owner.kind != "event_choice" or not owner.instantiate):
                raise ValueError(f"{owner.id}: a parallel Event-Based Gateway must instantiate the process")
            if owner.start_event == "error" and (not owner.start_interrupting or owner.inputs):
                raise ValueError(f"{owner.id}: an event subprocess requires an interrupting Error Start Event without inputs")
            if owner.start_event == "signal" and (owner.kind != "start" or _identities is not None and not _event_body):
                raise ValueError(f"{owner.id}: a Signal Start Event requires a process or an event subprocess")
            if not owner.start_interrupting and not (owner.start_event in {
                    "timer", "message", "signal", "escalation", "compensation", "multiple"} and _event_body):
                raise ValueError(f"{owner.id}: this Start Event cannot be non-interrupting")
            if owner.start_event == "compensation" and (not _event_body or owner.kind != "start"):
                raise ValueError(f"{owner.id}: a Compensation Start Event requires an event subprocess")
            if owner.end_event is not None and owner.kind != "end":
                raise ValueError(f"{owner.id}: an End Event definition requires an End Event")
            if owner.completion_signal is not None and (owner.kind != "signal_boundary" or owner.signal is not None):
                raise ValueError(f"{owner.id}: a default multi-instance Signal requires an unnamed Signal boundary")
            if (owner.signal is not None or owner.completion_signal is not None) != (owner.kind in {"signal_throw", "signal_catch", "signal_boundary"}
                    or owner.end_event == "signal" or owner.start_event == "signal"):
                raise ValueError(f"{owner.id}: a Signal event requires its BPMN Signal declaration")
            if (owner.escalation_event is not None) != (owner.kind in {"escalation_throw", "escalation_boundary"}
                    or owner.start_event == "escalation" or owner.end_event == "escalation"):
                raise ValueError(f"{owner.id}: an Escalation Event requires its BPMN Event Definition")
            if owner.throws_escalation and (owner.escalation_event is None or owner.escalation_event.code is None):
                raise ValueError(f"{owner.id}: an Escalation throw requires an escalation code")
            if owner.escalation_event is not None and (owner.inputs and not (owner.throws_escalation and owner.escalation_data)
                    or owner.kind != "end" and owner.outputs and (owner.throws_escalation or owner.escalation_data is None)):
                raise ValueError(f"{owner.id}: select BPMN Escalation variables through their data association")
            if owner.signal is not None and (owner.inputs and not (owner.sends_signal and owner.signal_data)
                    or owner.kind != "end" and owner.outputs and (owner.sends_signal or owner.signal_data is None)):
                raise ValueError(f"{owner.id}: select BPMN Signal variables through their data association")
            if owner.end_event in {"error", "terminate"} and owner.outputs:
                raise ValueError(f"{owner.id}: an interrupting End Event does not select data outputs")
            if owner.body is not None and (owner.kind == "subprocess" or owner.multi_instance is not None or owner.standard_loop is not None) and (owner.inputs or owner.outputs):
                raise ValueError(f"{owner.id}: configure subprocess data in the loop or its activities")
            if not owner.cancel_activity and owner.kind not in ATTACHED_EVENT_KINDS:
                raise ValueError(f"{owner.id}: only an attached catch event can be non-interrupting")
            if (owner.kind in {"if", "inclusive", "complex", "foreach", "start", "event_choice", "message_throw", "multiple_throw", "send_task", *BOUNDARY_KINDS, *WAIT_KINDS}
                    and owner.outputs and not (owner.multiple_triggers or owner.event_data is not None and not owner.sends_event_data)):
                raise ValueError(f"{owner.id}: {owner.kind} nodes cannot have output variables")
            if ((owner.kind in {"inclusive", "complex", "foreach", "event_choice", "error_boundary"}
                    or owner.kind == "end" and not owner.sends_event_data) and owner.inputs):
                raise ValueError(f"{owner.id}: {owner.kind} nodes cannot have input variables")
            if owner.kind in PASS_THROUGH_EVENTS and not owner.throws_escalation and (owner.inputs or owner.outputs):
                raise ValueError(f"{owner.id}: {owner.kind} events cannot select data variables")
    identities = [node.id for node in graph.nodes] + [flow.id for flow in graph.flows]
    identities.extend(prop.binding.ref for prop in graph.local_properties)
    if graph.io_specification is not None:
        identities.extend(graph.io_specification.xml_ids)
    identities.extend(identity for node in graph.nodes if node.call_data is not None for identity in node.call_data.xml_ids)
    identities.extend(identity for node in graph.nodes if node.human_performer is not None for identity in node.human_performer.xml_ids)
    identities.extend(event.id for node in graph.nodes if (event := node.escalation_event) is not None and event.id is not None)
    identities.extend(event.id for node in graph.nodes if (event := node.compensation_event) is not None and event.id is not None)
    identities.extend(event.id for node in graph.nodes if (event := node.cancel_event) is not None and event.id is not None)
    identities.extend(event.definition_id for node in graph.nodes for event in [*node.multiple_results, *node.multiple_triggers]
        if event.definition_id is not None)
    identities.extend(identity for node in graph.nodes if node.multi_instance is not None
        for identity in node.multi_instance.xml_ids)
    identities.extend(activation.expression_ref for node in graph.nodes if node.complex_gateway is not None
        and (activation := node.complex_gateway.activation) is not None and activation.expression_ref is not None)
    identities.extend(link.id for node in graph.nodes if (link := node.link_event) is not None
        and link.id is not None and not link.shared)
    if len(set(identities)) != len(identities):
        raise ValueError("Node and flow identifiers must be unique")
    global_ids: set[str] = _identities if _identities is not None else set()
    if global_ids.intersection(identities):
        raise ValueError("BPMN identifiers must also be unique across subprocess bodies")
    global_ids.update(identities)
    nodes = {node.id: node for node in graph.nodes}
    local_actors = {actor.id: actor.kind for actor in graph.actors}
    if len(local_actors) != len(graph.actors):
        raise ValueError("Actor identifiers must be unique within a graph")
    if RELATIVE_ACTORS.keys() & local_actors.keys():
        raise ValueError("The launching agent and its manager are resolved at launch")
    actors = {**(_actor_kinds or RELATIVE_ACTORS), **local_actors}
    for actor in graph.actors:
        if not actor.name.strip() or (actor.kind == "agent" and actor.user_id is not None) or (actor.kind == "human" and actor.agent_id is not None):
            raise ValueError("An actor must have a name and an assignment of its own type")
    for node in graph.nodes:
        mode = node.config.get("mode")
        if "ai_mode" in node.config:
            if node.kind not in {"if", "task"} or not graph.typed or node.config["ai_mode"] not in ("task", "llm"):
                raise ValueError("AI execution modes belong to typed tasks or IF activities and require task or llm")
        direct_llm = node.config.get("ai_mode") == "llm" and (node.kind == "task" or node.kind == "if" and mode == "ai")
        if direct_llm and "llm_profile" in node.config:
            from app.llm import model_usages
            from app.llm.contracts import InferenceProfileSelection

            selection = InferenceProfileSelection.model_validate(node.config["llm_profile"])
            if "llm_id" in node.config or (selection.model_field == model_usages.DECISION) != (node.kind == "if"):
                raise ValueError("Use a text profile tier for an LLM task and the decision usage for a decision IF")
        elif direct_llm:
            model_id = node.config.get("llm_id")
            if type(model_id) is not int or model_id <= 0:
                raise ValueError("A simple LLM activity requires a configured model")
        if node.kind == "if" and mode is not None:
            if not graph.typed or mode not in ("ai", "code", "human"):
                raise ValueError("IF processing modes require the typed profile and ai, code or human")
            if mode == "code" and not str(node.config.get("code", "")).strip():
                raise ValueError("A code IF requires Python source")
            question_variable = node.config.get("human_prompt_variable") if mode == "human" else None
            if question_variable is not None:
                if (not isinstance(question_variable, str) or question_variable not in node.inputs
                        or registry[question_variable].type != "string"):
                    raise ValueError(f"{node.id}: the human question must use a selected text input")
            elif mode != "code" and not node.human_instructions.strip():
                raise ValueError("An AI or human IF requires instructions")
            assigned = actors.get(str(node.config.get("actor", "")))
            if mode == "human" and assigned != "human":
                raise ValueError("A human IF requires a human actor")
            if mode == "ai" and not direct_llm and assigned is not None and assigned != "agent":
                raise ValueError("An AI actor permits only AI or code processing")
        if "external_output_typed" in node.config and type(node.config["external_output_typed"]) is not bool:
            raise ValueError(f"{node.id}: external_output_typed must be a boolean")
        if "dataset_code" in node.config and type(node.config["dataset_code"]) is not bool:
            raise ValueError(f"{node.id}: dataset_code must be a boolean")
        for script in ("preprocess", "postprocess", "code"):
            if script in node.config and (not graph.typed or not isinstance(node.config[script], str) or len(node.config[script]) > 100_000):
                raise ValueError(f"{node.id}: scripts require bounded Python source and the typed profile")
        if node.kind in PYTHON_ACTIVITY_KINDS and (not graph.typed or not str(node.config.get("code", "")).strip()):
            raise ValueError(f"{node.id}: a Code activity requires Python source and the typed profile")
        if "capabilities" in node.config:
            if node.kind != "python":
                raise ValueError(f"{node.id}: only Isolated Python may declare capabilities")
            capabilities.validate_python(node.config["capabilities"])
        actor_key = node.config.get("actor")
        if actor_key is not None:
            if not isinstance(actor_key, str) or actor_key not in actors:
                raise ValueError("An activity references an unknown actor")
            unrestricted = direct_llm or node.kind in PYTHON_ACTIVITY_KINDS or node.kind == "if" and mode == "code"
            required = "human" if node.human_activity else "agent" if not unrestricted and (node.kind == "task" or graph.typed and node.kind in ACTIVITY_KINDS) else None
            if required and actors[actor_key] != required:
                raise ValueError("Human and agent tasks cannot exchange actor types")
        elif node.kind == "human_task" or (
                (human := node.global_user_task) is not None and node.human_performer is None and human.performer is None):
            raise ValueError("A human task requires a human actor")
    starts = [node for node in graph.nodes if node.kind == "start"]
    has_instantiating_entry = any(node.instantiate for node in graph.nodes)
    has_end = any(node.kind == "end" for node in graph.nodes)
    bpmn_tokens = graph.token_semantics == "bpmn"
    implicit = (_implicit_boundaries or bpmn_tokens) and not starts and not has_end
    if bpmn_tokens:
        if _identities is not None and len(starts) > 1:
            raise ValueError("The native BPMN engine supports at most one explicit Start Event per embedded scope")
        if starts and not has_end:
            raise ValueError("A scope with a Start Event requires at least one End Event")
        if has_end and not starts and not has_instantiating_entry:
            raise ValueError("A scope with an End Event requires at least one Start Event or an instantiating entry")
    elif not implicit and (len(starts) != 1 or not has_end):
        raise ValueError("A workflow requires exactly one start and at least one end")
    if _event_body and (not starts or starts[0].start_event is None):
        raise ValueError("An event subprocess requires a triggered Start Event")
    for flow in graph.flows:
        if flow.source not in nodes or flow.target not in nodes:
            raise ValueError("A sequence flow references an unknown node")
        source, target = nodes[flow.source], nodes[flow.target]
        if flow.compensation_association:
            if (source.kind != "compensation_boundary" or not target.is_for_compensation or flow.condition is not None
                    or flow.loop_return is not None or flow.foreach_branch is not None or flow.called_start_event_id is not None):
                raise ValueError(f"{flow.id}: a Compensation Association must link its boundary to a compensation activity")
            continue
        if source.kind == "compensation_boundary" or source.is_for_compensation or target.is_for_compensation:
            raise ValueError(f"{flow.id}: compensation handlers cannot have sequence flows")
        if flow.called_start_event_id is not None and (
                not bpmn_tokens or nodes[flow.target].kind != "call" or nodes[flow.target].global_task is not None):
            raise ValueError(f"{flow.id}: a called Start Event requires a BPMN sequence flow into a Call Activity")
        if flow.called_start_event_id is not None and target.direct_call:
            raise ValueError(f"{flow.id}: a direct call uses the called process's default entry")
        if nodes[flow.source].event_subprocess or nodes[flow.target].event_subprocess:
            raise ValueError("Event subprocesses cannot have sequence flows")
        if flow.condition is not None:
            source = nodes[flow.source]
            if source.kind != "if" and source.conditional_gateway is None and not source.is_activity:
                raise ValueError("Conditions require an activity or a conditional gateway")
            if source.conditional_gateway is None and not source.is_activity:
                parse_expression(flow.condition)
        if flow.loop_return is not None:
            _validate_loop_return(graph, flow, nodes, flow.loop_return)
        if flow.foreach_branch is not None and (nodes[flow.source].kind != "foreach" or flow.condition is not None or flow.loop_return is not None):
            raise ValueError(f"{flow.id}: FOREACH branches require an unconditional output of a FOREACH")
    _validate_links(graph)
    visited, returns = _sequence_topology(graph)
    if returns and graph.token_semantics == "galaris":
        raise ValueError("Cycles require an explicit return to an IF or a structured subprocess")
    if visited != {node.id for node in graph.nodes if not node.event_subprocess}:
        raise ValueError("Every node must be reachable from the start")
    foreach_bodies: set[str] = set()
    for node in graph.nodes:
        if node.kind == "foreach":
            foreach_bodies.update(_validate_foreach(graph, node, registry))
    handler_codes: set[tuple[str, str | None]] = set()
    for node in graph.nodes:
        outgoing = graph.outgoing(node.id)
        incoming = graph.incoming(node.id)
        compensation = node.compensation_event
        if (compensation is not None) != (node.throws_compensation or node.kind == "compensation_boundary" or node.start_event == "compensation"):
            raise ValueError(f"{node.id}: a Compensation Event needs its definition")
        if compensation is not None:
            if node.inputs or node.outputs or compensation.id is not None and compensation.reference is not None:
                raise ValueError(f"{node.id}: invalid Compensation Event")
            if compensation.activity is not None and not node.throws_compensation:
                raise ValueError(f"{node.id}: a Compensation throw must reference an activity in its scope")
            if node.kind == "compensation_throw" and (not incoming or not outgoing):
                raise ValueError(f"{node.id}: an Intermediate Compensation Event requires incoming and outgoing sequence flow")
        compensation_requests = [result.compensation for result in node.multiple_results if isinstance(result, MultipleEndCompensation)]
        for request in ([compensation, *compensation_requests] if compensation is not None else compensation_requests):
            if (activity := request.activity) is not None:
                target = nodes.get(activity) or (_parent_compensation or {}).get(activity)
                if target is None or not target.is_activity or target.is_for_compensation:
                    raise ValueError(f"{node.id}: a Compensation throw must reference an activity in its scope")
        if node.is_for_compensation and (not node.is_activity or node.instantiate
                or len(incoming) != 1 or not incoming[0].compensation_association):
            raise ValueError(f"{node.id}: a compensation activity needs one incoming Compensation Association")
        if (node.kind == "end" and outgoing or not implicit and node.kind != "end" and not node.throws_link and not node.event_subprocess
                and not node.is_for_compensation and node.id not in foreach_bodies and not outgoing):
            raise ValueError("Only end events may have no outgoing flow")
        if node.kind == "event_none" and (not incoming or not outgoing):
            raise ValueError(f"{node.id}: a None Intermediate Event requires incoming and outgoing sequence flow")
        if node.kind == "escalation_throw" and (not incoming or not outgoing):
            raise ValueError(f"{node.id}: an Intermediate Escalation Event requires incoming and outgoing sequence flow")
        if node.kind == "multiple_throw" and not node.throws_link and (not incoming or not outgoing):
            raise ValueError(f"{node.id}: an Intermediate Multiple Throw Event requires incoming and outgoing sequence flow")
        if node.kind in {"signal_throw", "signal_catch"} and (not incoming or not outgoing):
            raise ValueError(f"{node.id}: an Intermediate Signal Event requires incoming and outgoing sequence flow")
        if node.kind == "start" and incoming:
            raise ValueError("Start events cannot have incoming flows")
        if node.instantiate and incoming:
            raise ValueError(f"{node.id}: an instantiating entry cannot have incoming sequence flows")
        if bpmn_tokens and node.kind == "end" and not incoming:
            raise ValueError(f"{node.id}: an End Event requires an incoming sequence flow")
        if node.message is not None and not (node.message_event or node.kind in MESSAGE_TASK_KINDS):
            raise ValueError(f"{node.id}: only Message events and tasks can reference a Message")
        if (node.sends_message or node.start_event == "message" or node.kind in {"receive_task", "message_boundary"}) and node.message is None:
            raise ValueError(f"{node.id}: a Message event or task requires a BPMN Message")
        if node.message_data is not None and node.message is None:
            raise ValueError(f"{node.id}: Message data requires a BPMN Message")
        if node.end_results and (node.kind != "end" or node.end_event != "multiple"):
            raise ValueError(f"{node.id}: end results require a Multiple End Event")
        if node.throw_results and node.kind != "multiple_throw":
            raise ValueError(f"{node.id}: throw results require an Intermediate Multiple Throw Event")
        if node.end_event == "multiple" or node.kind == "multiple_throw":
            control_types = (MultipleEndTerminate, MultipleEndCancel)
            results = node.multiple_results
            label = "Multiple End Event" if node.kind == "end" else "Intermediate Multiple Throw Event"
            if (len(results) < 2
                    or len({result.data is not None for result in results
                        if not isinstance(result, (*control_types, MultipleEndCompensation, MultipleLinkResult))}) > 1
                    or any(result.definition_id is not None and result.definition_ref is not None for result in results)):
                raise ValueError(f"{node.id}: a {label} requires at least two compatible results")
            error_count = sum(isinstance(result, MultipleEndError) for result in results)
            has_transaction_cancel = node.cancels_transaction
            has_escalation = any(isinstance(result, MultipleEndEscalation) for result in results)
            if has_escalation and any(isinstance(result, control_types) for result in results):
                raise ValueError(f"{node.id}: combining Escalation with Cancel or Terminate is unsupported")
            if error_count and (error_count > 1 or has_transaction_cancel or has_escalation):
                raise ValueError(f"{node.id}: combining Error with another Error, Cancel or Escalation is unsupported")
            shared = [result.definition_ref is not None for result in results]
            if shared != sorted(shared):
                raise ValueError(f"{node.id}: inline Event Definitions must precede references")
            for result in results:
                if isinstance(result, control_types) and result.data is not None:
                    raise ValueError(f"{node.id}: Cancel and Terminate Events cannot carry data")
                if result.data is not None and (not graph.typed or any(prop.variable not in node.inputs
                        or (variable := registry.get(prop.variable)) is None or variable.type != prop.item.variable_type
                        for prop in result.data.properties)):
                    raise ValueError(f"{node.id}: invalid {label} data association")
                if (isinstance(result, SignalEventAlternative) and result.data is not None
                        and result.data.declaration() != result.signal.item):
                    raise ValueError(f"{node.id}: a {label} Signal input must match the declared Signal ItemDefinition")
                if isinstance(result, MultipleEndEscalation) and (result.escalation.code is None or result.data is not None
                        and (result.escalation.item is None or result.data.contract != result.escalation.item.contract)):
                    raise ValueError(f"{node.id}: a {label} Escalation requires a code and equivalent ItemDefinition")
                if isinstance(result, MultipleEndError) and result.data is not None and result.data.declaration() != result.error.item:
                    raise ValueError(f"{node.id}: a Multiple End Event Error input must match the declared Error ItemDefinition")
        if signal_binding := node.signal_data:
            item = node.signal.item if node.signal is not None else None
            if node.completion_signal is not None:
                if signal_binding.structure != "object" or signal_binding.collection:
                    raise ValueError(f"{node.id}: a default multi-instance Signal carries an object of instance counters")
            elif item is None or signal_binding.declaration() != item:
                raise ValueError(f"{node.id}: Signal data requires the declared BPMN Signal ItemDefinition")
        if escalation_binding := node.escalation_data:
            event = node.escalation_event
            escalation = event.escalation if event is not None else None
            if (event is None or escalation is not None and (escalation.item is None or escalation.item.contract != escalation_binding.contract)):
                raise ValueError(f"{node.id}: Escalation data requires an equivalent BPMN ItemDefinition")
        if binding := node.event_data:
            sending = node.sends_event_data
            properties = binding.properties
            if (not graph.typed or any((variable := registry.get(prop.variable)) is None or variable.type != prop.item.variable_type
                    for prop in properties)
                or (sending and any(prop.variable not in node.inputs for prop in properties))
                or (not sending and (len(properties) != 1 or node.outputs != [properties[0].variable]))):
                family = "Escalation" if node.escalation_data is not None else "Signal" if node.signal_data is not None else "Message"
                raise ValueError(f"{node.id}: the {family} data association requires a matching typed variable")
            if isinstance(node.multi_instance, MultiInstanceCollection) or node.multi_instance is not None and node.multi_instance.output is not None:
                raise ValueError(f"{node.id}: event data cannot share a port with a multi-instance collection")
        if not graph.typed and (node.kind == "event_wait" and node.message is None and not node.catch_triggers
                or node.kind in {"error_boundary", "event_choice"} and not bpmn_tokens):
            raise ValueError("Process events require the typed profile")
        if node.kind in {"timer", "timer_boundary"} or node.start_event == "timer":
            timer = TimerSettings.model_validate(node.config)
            validate_timer_settings(node.id, timer)
            if timer.date_variable is not None and (timer.date_variable not in node.inputs or registry[timer.date_variable].type != "datetime"):
                raise ValueError(f"{node.id}: select a datetime input for the deadline")
        if (node.kind in {"event_wait", "receive_task", "message_boundary"} and not node.catch_triggers
                or node.sends_message or node.start_event == "message" and _event_body):
            if node.message is not None and "event_name" in node.config:
                raise ValueError(f"{node.id}: use the BPMN Message reference or a named signal")
            variable = (EventSettings.model_validate(node.config).correlation_variable if node.message is None
                else node.config.get("correlation_variable"))
            if variable is not None and (not isinstance(variable, str) or variable not in node.inputs
                    or registry[variable].type != "string"):
                raise ValueError(f"{node.id}: select a string input for event correlation")
        if node.kind == "event_choice":
            targets = {flow.target for flow in outgoing}
            if (len(outgoing) < 2 or len(targets) != len(outgoing) or
                    any(nodes[target].kind not in WAIT_KINDS or len(graph.incoming(target)) != 1 for target in targets)):
                raise ValueError(f"{node.id}: connect the event choice to at least two distinct waits with no other incoming flow")
            if node.instantiate:
                if node.parallel_event_gateway and any(nodes[target].message is None for target in targets):
                    raise ValueError(f"{node.id}: parallel instantiating Event-Based Gateways require BPMN Message branches")
                if any(nodes[target].message is None and nodes[target].kind != "signal_catch" for target in targets):
                    raise ValueError(f"{node.id}: exclusive instantiating Event-Based Gateways require BPMN Message or Signal branches")
            receivers = [nodes[target] for target in targets if nodes[target].kind == "receive_task"]
            if receivers and any(nodes[target].message_event and nodes[target].kind == "event_wait"
                    or any(isinstance(trigger, MessageEventAlternative) for trigger in nodes[target].catch_triggers)
                    for target in targets):
                raise ValueError(f"{node.id}: choose either Receive Tasks or Message catch events in an Event-Based Gateway")
            for receiver in receivers:
                if any(nodes[flow.target].kind in BOUNDARY_KINDS for flow in graph.outgoing(receiver.id)):
                    raise ValueError(f"{receiver.id}: an Event-Based Gateway Receive Task cannot have attached events")
                if receiver.multi_instance is not None or receiver.standard_loop is not None:
                    raise ValueError(f"{receiver.id}: repeating a Receive Task after an Event-Based Gateway is unsupported")
        if node.start_event == "error" or node.end_event == "error" or node.kind == "error_boundary":
            code = node.config.get("error_code")
            if node.end_event == "error" and code is None:
                raise ValueError(f"{node.id}: an Error End Event requires an error code")
            if code is not None and (not isinstance(code, str) or not re.fullmatch(r"[A-Za-z0-9_.-]{1,100}", code)):
                raise ValueError(f"{node.id}: invalid error code")
        if node.kind in BOUNDARY_KINDS:
            if len(incoming) != 1 or incoming[0].condition is not None or incoming[0].loop_return is not None or incoming[0].foreach_branch is not None:
                raise ValueError(f"{node.id}: attach the boundary event to exactly one activity")
            source = nodes[incoming[0].source]
            if source.event_subprocess or source.body is None and source.kind not in ACTIVITY_KINDS:
                raise ValueError(f"{node.id}: a boundary event must be attached to an activity")
            if node.completion_signal is not None:
                notice = source.multi_instance.notification if source.multi_instance is not None else None
                if not isinstance(notice, MultiInstanceNotification) or notice.signal is not None:
                    raise ValueError(f"{node.id}: the attached activity must use a default multi-instance Signal")
            notice = source.multi_instance.notification if source.multi_instance is not None else None
            emits_error = isinstance(notice, MultiInstanceComplexBehavior) and any(isinstance(rule, MultiInstanceErrorRule) for rule in notice.rules)
            if node.kind == "error_boundary" and source.body is None and not emits_error and (source.kind not in {"rest", "code", "call"}
                    or source.standard_loop is not None or source.multi_instance is not None):
                raise ValueError(f"{node.id}: unsupported activity for an error boundary event")
            siblings = [nodes[flow.target] for flow in graph.outgoing(source.id)]
            if node.kind == "cancel_boundary" and (source.transaction is None or not node.cancel_activity
                    or sum(event.kind == "cancel_boundary" for event in siblings) != 1):
                raise ValueError(f"{node.id}: a Cancel boundary must be interrupting and unique on its Transaction")
            if node.kind == "error_boundary":
                codes = [event.config.get("error_code") for event in siblings if event.kind == "error_boundary"]
                if codes.count(node.config.get("error_code")) != 1:
                    raise ValueError(f"{node.id}: use distinct error handlers")
            if (escalation := node.escalation_event) is not None:
                codes = [event.escalation_event.code for event in siblings if event.kind == "escalation_boundary" and event.escalation_event is not None]
                if codes.count(escalation.code) != 1:
                    raise ValueError(f"{node.id}: use distinct escalation handlers")
            if node.kind == "compensation_boundary" and (len(outgoing) != 1 or not outgoing[0].compensation_association
                    or sum(event.kind == "compensation_boundary" for event in siblings) != 1):
                raise ValueError(f"{node.id}: attach one Compensation Association and one Compensation boundary per activity")
            if not implicit and all(event.kind in BOUNDARY_KINDS for event in siblings):
                raise ValueError(f"{node.id}: an activity with a boundary event needs a normal continuation")
        if (synchronization := node.synchronization) is not None:
            if node.kind != synchronization.gateway_kind:
                raise ValueError(f"{node.id}: the synchronization mode does not match its gateway")
            if synchronization.mode == "predecessors" and (not incoming or len(outgoing) != 1):
                raise ValueError(f"{node.id}: synchronization needs a predecessor and one outgoing link")
            if synchronization.mode != "predecessors" and (len(incoming) < 2 or len(outgoing) != 1):
                raise ValueError(f"{node.id}: synchronization needs at least two incoming links and one outgoing link")
            minimum = synchronization.minimum
            if (minimum is None and synchronization.mode == "minimum" or minimum is not None and
                    (synchronization.gateway_kind != "complex" or minimum > len(synchronization.input_groups(incoming)))):
                raise ValueError(f"{node.id}: choose a minimum within the number of incoming links")
            gateway = node.conditional_gateway
            if (outgoing[0].condition is not None or gateway is not None and gateway.default_flow is not None
                    or node.complex_gateway is not None and node.complex_gateway.activation is not None):
                raise ValueError(f"{node.id}: synchronization uses only its configured waiting rule")
        if "case_when" in node.config:
            _validate_case_when(node, outgoing)
        if (gateway := node.conditional_gateway) is not None:
            name = "exclusive" if node.kind == "if" else node.kind
            if len(incoming) < 2 and len(outgoing) < 2 and node.synchronization is None:
                raise ValueError(f"{node.id}: the {name} gateway must split or merge sequence flows")
            if gateway.default_flow is not None and all(flow.id != gateway.default_flow for flow in outgoing):
                raise ValueError(f"{node.id}: the default flow must be an outgoing flow of the gateway")
            if node.kind == "complex" and not incoming:
                raise ValueError(f"{node.id}: the complex gateway requires an incoming flow")
            if not outgoing and (node.kind == "complex" or not (bpmn_tokens and implicit)):
                raise ValueError(f"{node.id}: the {name} gateway requires an outgoing flow")
            for flow in outgoing:
                if flow.id == gateway.default_flow:
                    continue
                if flow.condition is None and len(outgoing) > 1:
                    raise ValueError(f"{flow.id}: a non-default branch of the {name} decision requires a condition")
                _validate_flow_xpath(flow)
        elif node.kind == "if":
            if node.config.get("mode") is not None and (len(outgoing) != 2 or {flow.condition for flow in outgoing} != {"decision", None}):
                raise ValueError("A configured IF requires exactly one True and one False output")
            defaults = [flow for flow in outgoing if flow.condition is None]
            if len(defaults) != 1:
                raise ValueError("An IF gateway requires exactly one default flow")
        elif node.is_activity:
            normal = [flow for flow in outgoing if nodes[flow.target].kind not in BOUNDARY_KINDS]
            if node.default_flow is not None and all(flow.id != node.default_flow for flow in normal):
                raise ValueError(f"{node.id}: the default flow must be an outgoing sequence flow of the activity")
            for flow in normal:
                if flow.condition is None or flow.id == node.default_flow:
                    continue
                if len(normal) < 2:
                    raise ValueError(f"{flow.id}: a conditional activity flow requires another outgoing sequence flow")
                _validate_flow_xpath(flow)
        if node.multi_instance is not None:
            if node.kind != "for" and node.kind not in ACTIVITY_KINDS:
                raise ValueError(f"{node.id}: multi-instance requires a BPMN activity")
            if "items" in node.config or "condition" in node.config:
                raise ValueError(f"{node.id}: multi-instance and historical loop expressions cannot be combined")
            if node.multi_instance.completion_after is not None and node.multi_instance.completion_condition is not None:
                raise ValueError(f"{node.id}: a multi-instance activity accepts one completion condition")
            if isinstance(node.multi_instance, MultiInstanceCollection):
                item = _iteration_variable(node.id, graph, node.multi_instance, registry)
                _assert_iteration_item_read_only([node], item.name)
            elif isinstance(node.multi_instance, MultiInstanceVariableCardinality):
                count_variable = registry.get(node.multi_instance.count_variable)
                if not graph.typed or count_variable is None or count_variable.type != "int":
                    raise ValueError(f"{node.id}: multi-instance cardinality requires a declared integer variable")
            elif isinstance(node.multi_instance, MultiInstanceExpressionCardinality):
                expression = node.multi_instance.cardinality_expression
                aliases = {prop.binding.name for prop in node.multi_instance.properties}
                unknown = association_variables(expression.xpath).difference(registry, aliases)
                if unknown:
                    raise ValueError(f"{node.id}: multi-instance cardinality requires a declared BPMN variable {min(unknown)}")
                for prop in node.multi_instance.properties:
                    variable = registry.get(prop.binding.variable)
                    if variable is None or variable.type != prop.binding.item.variable_type:
                        raise ValueError(f"{node.id}: invalid BPMN cardinality Property {prop.binding.ref}")
            if (output := node.multi_instance.output) is not None:
                _validate_multi_instance_output(graph, node, output, registry)
        if (standard := node.standard_loop) is not None:
            if node.kind != "for" and node.kind not in ACTIVITY_KINDS:
                raise ValueError(f"{node.id}: a standard loop requires a BPMN activity")
            if node.multi_instance is not None or "items" in node.config or "condition" in node.config:
                raise ValueError(f"{node.id}: standard loop characteristics cannot be combined with another loop")
            compile_xpath(standard.condition)
        if node.kind in {"subprocess", "for", "while"}:
            if node.body is None:
                raise ValueError("An embedded subprocess requires a body")
            if node.transaction is not None and any(entry.cancels_transaction for entry in node.body.nodes) and not any(
                    nodes[flow.target].kind == "cancel_boundary" for flow in outgoing):
                raise ValueError(f"{node.id}: a Transaction with a Cancel End Event needs a Cancel boundary")
            sees_parent_for_compensation = node.event_subprocess and any(
                entry.start_event in {"error", "compensation"} for entry in node.body.nodes)
            validate_graph(node.body, global_ids, graph.variables if _variables is None else _variables,
                _implicit_boundaries=node.kind == "subprocess" and not node.event_subprocess, _event_body=node.event_subprocess,
                _transaction_body=node.transaction is not None, _parent_compensation=nodes if sees_parent_for_compensation else None,
                _local_names=_local_names, _visible_properties=visible, _actor_kinds=actors)
            repeats = node.kind in {"for", "while"} or node.standard_loop is not None or node.multi_instance is not None
            if repeats and not subprocess_entries(node.body):
                raise ValueError(f"{node.id}: a repeating subprocess requires a body entry")
            if node.event_subprocess:
                start = next(entry for entry in node.body.nodes if entry.kind == "start")
                if start.start_event in {"error", "escalation", "compensation"}:
                    code = start.escalation_event.code if start.escalation_event is not None else start.config.get("error_code")
                    key = (start.start_event, code)
                    if key in handler_codes:
                        raise ValueError(f"Use distinct {start.start_event} triggers for event subprocesses in the same scope")
                    handler_codes.add(key)
            if node.body.schema_version != graph.schema_version:
                raise ValueError("Inline subprocesses must use the same data profile")
            if node.kind in {"for", "while"} and node.multi_instance is None and node.standard_loop is None:
                expression = node.config.get("items" if node.kind == "for" else "condition")
                if not isinstance(expression, str):
                    raise ValueError("A loop requires an items or condition expression")
                parse_expression(expression)
        elif node.body is not None:
            raise ValueError("Only embedded subprocesses have inline bodies")
        if node.kind in {"task", "human_task"} and not node.human_instructions.strip():
            raise ValueError("Each Task requires instructions for its prompt")
        if node.called_element is not None and node.kind != "call":
            raise ValueError(f"{node.id}: calledElement requires a Call Activity")
        if node.kind == "call" and node.called_process_code is None and node.called_element is None:
            raise ValueError(f"{node.title or node.id}: Select a process to call")
        if node.direct_call and (
            not graph.typed or node.called_process_code is None or node.called_element is not None
            or node.call_data is not None or node.global_task is not None
            or {"input_mapping", "external_output", "external_output_typed", "preprocess", "postprocess"} & node.config.keys()
        ):
            raise ValueError(f"{node.id}: a direct process call requires typed variables and a registered process")
        if node.kind == "tool_call" and not str(node.config.get("tool", "")).strip():
            raise ValueError("A tool activity requires an operation name")
        if node.kind == "rest" and (not graph.typed or not str(node.config.get("service_code", "")).strip()):
            raise ValueError("A REST activity requires the typed profile and a Tool code")
        if node.kind == "parallel" and not graph.synchronizes_all_inputs(node) and len(incoming) > 1 and len(outgoing) > 1:
            raise ValueError("Use distinct parallel split and join gateways")
    return graph


def _validate_foreach(graph: Workflow, node: Node, registry: dict[str, Variable]) -> set[str]:
    binding_error = f"{node.id}: FOREACH requires an Array and a distinct item variable from the process registry"
    try:
        settings = ForeachSettings.model_validate(node.config)
    except ValidationError:
        raise ValueError(binding_error) from None
    item = _iteration_variable(node.id, graph, settings, registry, activity="FOREACH")
    outputs = graph.outgoing(node.id)
    if len(outputs) != 2 or {flow.foreach_branch for flow in outputs} != {"each", "done"}:
        raise ValueError(f"{node.id}: FOREACH requires exactly one Each item and one Done branch")
    each = next(flow for flow in outputs if flow.foreach_branch == "each")
    done = next(flow for flow in outputs if flow.foreach_branch == "done")
    body: set[str] = set()
    pending = [each.target]
    while pending:
        key = pending.pop()
        if key not in body:
            body.add(key)
            pending.extend(flow.target for flow in graph.outgoing(key, include_loop_returns=False))
    if done.target in body or any(
        flow.target in body and flow.source not in body and flow.id != each.id
        or flow.source in body and flow.target not in body
        for flow in graph.flows
    ):
        raise ValueError(f"{node.id}: the FOREACH body and its continuation must be separate")
    body_nodes = [candidate for candidate in graph.nodes if candidate.id in body]
    if any(candidate.kind == "end" and candidate.outputs for candidate in body_nodes):
        raise ValueError(f"{node.id}: end events inside FOREACH cannot declare process outputs")
    _assert_iteration_item_read_only(body_nodes, item.name)
    return body


def _iteration_variable(node_id: str, graph: Workflow, settings: ForeachSettings,
                        registry: dict[str, Variable], *, activity: str = "Multi-instance") -> Variable:
    array = registry.get(settings.array_variable)
    item = registry.get(settings.item_variable)
    if not graph.typed or array is None or array.type != "array" or item is None or array.name == item.name:
        raise ValueError(f"{node_id}: {activity} requires an Array and a distinct item variable from the process registry")
    return item


def _assert_iteration_item_read_only(nodes: list[Node], name: str) -> None:
    pending = nodes.copy()
    while pending:
        node = pending.pop()
        output = node.multi_instance.output if node.multi_instance is not None else None
        if name in node.outputs or output is not None and name == output.array_variable:
            raise ValueError(f"{node.id}: the iteration item variable is read-only in its body")
        if node.body is not None:
            pending.extend(node.body.nodes)


def _validate_multi_instance_output(graph: Workflow, node: Node, output: MultiInstanceOutput,
                                    registry: dict[str, Variable]) -> None:
    collection = registry.get(output.array_variable)
    item = registry.get(output.item_variable)
    if not graph.typed or collection is None or collection.type != "array" or item is None or item.type == "array":
        raise ValueError(f"{node.id}: multi-instance output requires an Array destination and a scalar variable")
    if node.body is None:
        if (collection.name in node.outputs or item.name not in node.outputs or item.name in node.inputs):
            raise ValueError(f"{node.id}: multi-instance output requires a selected scalar activity output")
        return
    if isinstance(node.multi_instance, MultiInstanceCollection) and item.name == node.multi_instance.item_variable:
        raise ValueError(f"{node.id}: use distinct input and output items in the subprocess")
    pending = node.body.nodes.copy()
    while pending:
        activity = pending.pop()
        settings = activity.multi_instance
        binding = settings.output if settings is not None else None
        if ((collection.name in activity.outputs and activity.kind != "end")
                or binding is not None and binding.array_variable == collection.name):
            raise ValueError(f"{activity.id}: the multi-instance output Array is published by the enclosing subprocess")
        if activity.body is not None:
            pending.extend(activity.body.nodes)


def _validate_loop_return(graph: Workflow, flow: Flow, nodes: dict[str, Node], settings: LoopReturn) -> None:
    source, target = nodes[flow.source], nodes[flow.target]
    branches = graph.outgoing(target.id)
    if (not graph.typed or target.kind != "if" or target.exclusive_gateway is not None
            or source.kind in {"start", "end", "if", "event_choice"}
            or flow.condition is not None or len(graph.outgoing(source.id)) != 1
            or sum(link.loop_return is not None for link in graph.incoming(target.id)) != 1
            or len(branches) != 2 or any(link.loop_return is not None for link in branches)
            or sum(link.condition is not None for link in branches) != 1):
        raise ValueError(f"{flow.id}: a loop return requires one unconditional continuation to a typed IF with True and False branches")
    true_branch = next(link for link in branches if link.condition is not None)
    body: set[str] = set()
    pending = [true_branch.target]
    while pending:
        key = pending.pop()
        if key in body:
            continue
        if key == target.id or not graph.outgoing(key):
            raise ValueError(f"{flow.id}: every True path must converge at the loop return")
        body.add(key)
        if key != source.id:
            pending.extend(link.target for link in graph.outgoing(key))
    if (source.id not in body or any(link.target in body and link.source not in body and link.id != true_branch.id
                                      for link in graph.flows)):
        raise ValueError(f"{flow.id}: the loop body must start only on the True branch and converge at the return")
    settings.deadline(datetime.now(timezone.utc))


def _activity_collection_refs(element: ET.Element, references: dict[str, str]) -> dict[str, str]:
    bpmn = f"{{{BPMN}}}"
    specifications = element.findall(bpmn + "ioSpecification")
    kinds = list(references)
    error = ValueError(f"{element.get('id', '')}: multi-instance requires a single collection {' and '.join(kinds)} association")
    if len(specifications) != 1:
        raise error
    specification = specifications[0]
    if [child.tag for child in specification] != [bpmn + name for name in (
            *("data" + kind.title() for kind in kinds), "inputSet", "outputSet")]:
        raise error
    result: dict[str, str] = {}
    for kind in ("input", "output"):
        data_tag = bpmn + "data" + kind.title()
        associations = element.findall(data_tag + "Association")
        io_set = specification.find(bpmn + kind + "Set")
        assert io_set is not None
        if (reference := references.get(kind)) is None:
            if len(io_set) or associations:
                raise error
            continue
        data = specification.find(data_tag)
        if (data is None or data.get("id") != reference or data.get("isCollection") not in {"true", "1"}
                or len(data) or set(data.attrib) - {"id", "name", "isCollection"}
                or len(io_set) != 1 or io_set[0].tag != data_tag + "Refs"
                or (io_set[0].text or "").strip() != reference or len(associations) != 1):
            raise error
        association = associations[0]
        if ([child.tag for child in association] != [bpmn + "sourceRef", bpmn + "targetRef"]
                or any(len(child) or child.attrib for child in (io_set[0], *association))):
            raise error
        internal, external = (1, 0) if kind == "input" else (0, 1)
        if (association[internal].text or "").strip() != reference:
            raise error
        result[kind] = (association[external].text or "").strip()
    return result


def multi_instance_threshold(identity: str, expression: str) -> int:
    content = expression.strip()
    if re.fullmatch(r"true\s*\(\s*\)", content):
        return 1
    threshold = re.fullmatch(r"\$numberOfCompletedInstances\s*>=\s*([1-9][0-9]{0,15})", content)
    if threshold is None or (count := int(threshold[1])) > MAX_SAFE_CARDINALITY:
        raise ValueError(f"{identity}: unsupported multi-instance completion condition")
    return count


def _read_completion(identity: str, expression: ET.Element, language: str,
                     references: dict[ET.Element, dict[str, str]]) -> tuple[int | None, EventExpression | None]:
    if expression.get("language", language) != XPATH or (expression.text or "").strip() in {"true", "false"}:
        raise ValueError(f"{identity}: unsupported multi-instance completion condition")
    condition = read_formal_expression(expression, label=f"{identity}: BPMN multi-instance completion", default_language=language,
        expanded_ref=lambda value, owner: _expanded_reference(value, owner, references), reference_namespaces=references)
    if condition.expression_ref is None and not condition.namespaces:
        try:
            return multi_instance_threshold(identity, condition.expression), None
        except ValueError:
            pass
    return None, condition


def multi_instance_count(identity: str, expression: str, explicit_language: str | None, default_language: str) -> int | str | None:
    count = expression.strip()
    language_error = ValueError(f"{identity}: unsupported multi-instance cardinality expression language")
    if explicit_language not in {None, XPATH}:
        raise language_error
    if re.fullmatch(r"\+?[0-9]+", count):
        digits = count.lstrip("+0") or "0"
        if len(digits) > 16 or int(digits) > MAX_SAFE_CARDINALITY:
            raise ValueError(f"{identity}: multi-instance cardinality exceeds the exact range of JSON integers")
        return int(digits)
    if re.fullmatch(r"-0*[1-9][0-9]*", count):
        raise ValueError(f"{identity}: multi-instance cardinality requires a non-negative integer literal or an XPath expression")
    variable = (re.fullmatch(rf"\$({XPATH_VARIABLE_NAME})", count)
        or re.fullmatch(rf"number\s*\(\s*\$({XPATH_VARIABLE_NAME})\s*\)", count))
    if (explicit_language or default_language) != XPATH:
        raise language_error
    return variable[1] if variable is not None else None


def standard_loop_limits(identity: str, test_before: str, loop_maximum: str | None) -> tuple[bool, int | None]:
    before = test_before.strip()
    if before not in {"true", "false", "1", "0"}:
        raise ValueError(f"{identity}: invalid standard loop testBefore")
    maximum = None
    if loop_maximum is not None:
        text = loop_maximum.strip()
        digits = text.lstrip("+-").lstrip("0") or "0"
        if (not re.fullmatch(r"[+-]?[0-9]+", text) or text.startswith("-") and digits != "0"
                or len(digits) > 16 or int(digits) > MAX_SAFE_CARDINALITY):
            raise ValueError(f"{identity}: invalid standard loop maximum")
        maximum = int(digits)
    return before in {"true", "1"}, maximum


def _read_standard_loop(element: ET.Element, expression_language: str) -> StandardLoop | None:
    bpmn = f"{{{BPMN}}}"
    markers = element.findall(bpmn + "standardLoopCharacteristics")
    if not markers:
        return None
    identity = element.get("id", "")
    marker = markers[0]
    if (len(markers) != 1 or set(marker.attrib) - {"id", "testBefore", "loopMaximum"}
            or any(element.get(key, "false") not in {"false", "0"} for key in ("triggeredByEvent", "isForCompensation"))):
        raise ValueError(f"{identity}: unsupported standard loop characteristics")
    before, maximum = standard_loop_limits(identity, marker.get("testBefore", "false"), marker.get("loopMaximum"))
    if [child.tag for child in marker] != [bpmn + "loopCondition"]:
        raise ValueError(f"{identity}: an executable standard loop requires a loopCondition")
    expression = marker[0]
    if (len(expression) or set(expression.attrib) - {"id", f"{{{XSI}}}type", "language"}
            or expression.get("language", expression_language) != XPATH):
        raise ValueError(f"{identity}: a standard loop requires a formal XPath condition")
    return StandardLoop(condition=expression.text or "", test_before=before, maximum=maximum)


def _read_multi_instance(element: ET.Element, collections: dict[str, ET.Element],
                         used_collections: set[str], expression_language: str,
                         references_by_element: dict[ET.Element, dict[str, str]],
                         read_properties: Callable[[], list[CallVariable]],
                         read_notification: Callable[[ET.Element, str], MultiInstanceBehavior | None],
                         call: CallData | None = None) -> MultiInstance | None:
    markers = element.findall(f"{{{BPMN}}}multiInstanceLoopCharacteristics")
    if not markers:
        return None
    identity = element.get("id", "")
    tag = element.tag.removeprefix(f"{{{BPMN}}}")
    if tag not in EMBEDDED_ACTIVITY_TAGS and _TAGS.get(tag) not in ACTIVITY_KINDS:
        raise ValueError(f"{identity}: multi-instance requires a BPMN activity")
    if (len(markers) != 1 or element.find(f"{{{BPMN}}}standardLoopCharacteristics") is not None
            or any(element.get(key, "false") not in {"false", "0"} for key in ("triggeredByEvent", "isForCompensation"))):
        raise ValueError(f"{identity}: unsupported combination of multi-instance activity characteristics")
    marker = markers[0]
    sequential = marker.get("isSequential", "false").strip()
    if sequential not in {"true", "1", "false", "0"}:
        raise ValueError(f"{identity}: invalid multi-instance isSequential")
    if set(marker.attrib) - {"id", "isSequential", "behavior", "oneBehaviorEventRef", "noneBehaviorEventRef"}:
        raise ValueError(f"{identity}: unsupported multi-instance attributes")
    notification = read_notification(marker, identity)
    is_sequential = sequential in {"true", "1"}

    children = list(marker)
    completion_after = None
    completion_condition = None
    if children and children[-1].tag == f"{{{BPMN}}}completionCondition":
        completion_after, completion_condition = _read_completion(identity, children.pop(), expression_language, references_by_element)
    bpmn = f"{{{BPMN}}}"
    parts = {child.tag.removeprefix(bpmn): child for child in children if child.tag.startswith(bpmn)}
    input_pair = ("loopDataInputRef", "inputDataItem")
    output_pair = ("loopDataOutputRef", "outputDataItem")
    by_cardinality = "loopCardinality" in parts
    has_output = any(key in parts for key in output_pair)
    expected = (["loopCardinality"] if by_cardinality else [input_pair[0]])
    if has_output:
        expected.append(output_pair[0])
    if not by_cardinality:
        expected.append(input_pair[1])
    if has_output:
        expected.append(output_pair[1])
    if isinstance(notification, MultiInstanceComplexBehavior):
        expected.extend(["complexBehaviorDefinition"] * len(notification.rules))
    if [child.tag for child in children] != [bpmn + name for name in expected]:
        raise ValueError(f"{identity}: unsupported multi-instance data or completion configuration")
    has_data_mappings = any(element.find(f"{{{BPMN}}}{name}") is not None
        for name in ("ioSpecification", "dataInputAssociation", "dataOutputAssociation"))
    pairs = {kind: pair for kind, pair in (("input", input_pair), ("output", output_pair)) if pair[0] in parts}
    if has_data_mappings and (tag in EMBEDDED_ACTIVITY_TAGS or not pairs and tag not in {"sendTask", "receiveTask", "callActivity"}):
        raise ValueError(f"{identity}: unsupported multi-instance activity data associations")
    references = {kind: (parts[pair[0]].text or "").strip() for kind, pair in pairs.items()}
    call_collections = {"input": call.collection_input, "output": call.collection_output} if call is not None else {}
    if references and tag not in EMBEDDED_ACTIVITY_TAGS and not call_collections:
        references = _activity_collection_refs(element, references)
    bindings: dict[str, MultiInstanceOutput] = {}
    for kind, (ref_tag, item_tag) in pairs.items():
        reference, data_item = parts[ref_tag], parts[item_tag]
        if (loop := call_collections.get(kind)) is not None:
            if (len(reference) or reference.attrib or len(data_item)
                    or set(data_item.attrib) - {"id", "name", "itemSubjectRef", "isCollection"}
                    or data_item.get("isCollection", "false") not in {"false", "0"}):
                raise ValueError(f"{identity}: invalid BPMN scalar loop item")
            bindings[kind] = MultiInstanceOutput(array_variable=loop.collection.binding.variable,
                item_variable=loop.item.name)
            continue
        collection_id = references[kind]
        collection = collections.get(collection_id)
        if (len(reference) or reference.attrib or collection is None or
                collection.get("isCollection") not in {"true", "1"} or len(collection) or
                set(collection.attrib) - {"id", "name", "isCollection"}):
            raise ValueError(f"{identity}: multi-instance {kind} association must reference a visible collection data object")
        if (len(data_item) or set(data_item.attrib) - {"id", "name", "isCollection"} or
                data_item.get("isCollection", "false") not in {"false", "0"}):
            raise ValueError(f"{identity}: multi-instance item must be a scalar data {kind}")
        used_collections.add(collection_id)
        bindings[kind] = MultiInstanceOutput(array_variable=collection.get("name") or collection_id,
            item_variable=data_item.get("name") or data_item.get("id", ""))
    output = bindings.get("output")
    if by_cardinality:
        expression = parts["loopCardinality"]
        count = multi_instance_count(identity, expression.text or "", expression.get("language"), expression_language)
        value = read_formal_expression(expression, label=f"{identity}: BPMN multi-instance cardinality",
            default_language=XPATH if isinstance(count, int) else expression_language,
            expanded_ref=lambda reference, owner: _expanded_reference(reference, owner, references_by_element),
            reference_namespaces=references_by_element)
        if isinstance(count, int) and value.expression_ref is None:
            return MultiInstanceCardinality(cardinality=count, is_sequential=is_sequential,
                completion_after=completion_after, completion_condition=completion_condition, notification=notification, output=output)
        if isinstance(count, str) and value.expression_ref is None:
            return MultiInstanceVariableCardinality(count_variable=count, is_sequential=is_sequential,
                completion_after=completion_after, completion_condition=completion_condition, notification=notification, output=output)
        return MultiInstanceExpressionCardinality(cardinality_expression=value, properties=read_properties(),
            is_sequential=is_sequential, completion_after=completion_after, completion_condition=completion_condition,
            notification=notification, output=output)

    binding = bindings["input"]
    return MultiInstanceCollection(array_variable=binding.array_variable, item_variable=binding.item_variable,
        is_sequential=is_sequential, completion_after=completion_after, completion_condition=completion_condition,
        notification=notification, output=output)


def _xml_with_reference_namespaces(xml: str) -> tuple[ET.Element, dict[ET.Element, dict[str, str]]]:
    references: dict[ET.Element, dict[str, str]] = {}
    scopes: list[dict[str, str]] = [{}]
    declared: dict[str, str] = {}
    root: ET.Element | None = None
    parser = ET.iterparse(StringIO(xml), events=("start", "end", "start-ns"))
    for event, value in parser:
        if event == "start-ns":
            prefix, uri = cast(tuple[str, str], value)
            declared[prefix] = uri
        elif event == "start":
            element = cast(ET.Element, value)
            if root is None:
                root = element
            scopes.append({**scopes[-1], **declared} if declared else scopes[-1])
            declared.clear()
            if (element.tag.removeprefix(f"{{{BPMN}}}") in {"eventDefinitionRef", "errorEventDefinition", "escalationEventDefinition", "compensateEventDefinition", "messageEventDefinition", "signalEventDefinition", "boundaryEvent", "association", "callActivity", "sendTask", "receiveTask", "messageFlow", "source", "target",
                    "message", "signal", "escalation", "error", "itemDefinition", "property", "dataInput", "dataOutput",
                    "outgoing", "operationRef", "inMessageRef", "outMessageRef", "condition", "conditionExpression", "completionCondition", "loopCardinality", "multiInstanceLoopCharacteristics",
                    "transformation", "from", "to", "expression"} or f"{{{XSI}}}type" in element.attrib
                    or "itemSubjectRef" in element.attrib or "definitionalCollaborationRef" in element.attrib
                    or element.tag in {f"{{{DI}}}BPMNShape", f"{{{DI}}}BPMNPlane", f"{{{DI}}}BPMNEdge"}):
                references[element] = scopes[-1]
        else:
            scopes.pop()
    assert root is not None
    return root, references


def _local_reference(value: str, element: ET.Element, namespace: str | None,
                     reference_namespaces: dict[ET.Element, dict[str, str]]) -> str:
    name, same_document = _reference_in_document(value, element, namespace, reference_namespaces)
    if not same_document:
        raise ValueError("Unsupported BPMN reference namespace")
    return name


def _reference_in_document(value: str, element: ET.Element, namespace: str | None,
                           reference_namespaces: dict[ET.Element, dict[str, str]]) -> tuple[str, bool]:
    prefix, separator, name = value.strip().rpartition(":")
    return name, not separator or namespace is not None and reference_namespaces.get(element, {}).get(prefix) == namespace


def _called_element(value: str, namespaces: dict[str, str]) -> CalledElement:
    prefix, separator, name = value.strip().rpartition(":")
    namespace = namespaces.get(prefix) if separator else None
    if separator and (not prefix or namespace is None):
        raise ValueError("A calledElement reference uses an undeclared namespace")
    return CalledElement(name=name, namespace=namespace)


def _event_definitions(element: ET.Element) -> list[ET.Element]:
    return [child for child in element if child.tag.endswith(("EventDefinition", "eventDefinitionRef"))]


def _resolve_event_definition(owner: ET.Element, definition: ET.Element, declarations: BpmnDeclarations) -> ET.Element:
    if definition.tag != f"{{{BPMN}}}eventDefinitionRef":
        return definition
    if not len(definition) and not definition.attrib:
        target = declarations.resolve(definition.text or "", definition)
        if target is not None and target.tag.endswith("EventDefinition"):
            return target
    raise ValueError(f"{owner.get('id', '')}: unsupported BPMN event definition")


def _read_event_definition(element: ET.Element, declarations: BpmnDeclarations) -> ET.Element | None:
    definitions = _event_definitions(element)
    if not definitions:
        return None
    if len(definitions) == 1:
        return _resolve_event_definition(element, definitions[0], declarations)
    raise ValueError(f"{element.get('id', '')}: unsupported BPMN event definition")


def read_timer_config(definition: ET.Element, reference_namespaces: dict[ET.Element, dict[str, str]], language: str,
                *, preserve_duration: bool = False) -> dict[str, Any]:
    expressions = [element for element in definition if element.tag in {
        f"{{{BPMN}}}timeDuration", f"{{{BPMN}}}timeDate", f"{{{BPMN}}}timeCycle"}]
    if len(expressions) != 1:
        raise ValueError("A BPMN timer needs exactly one expression")
    expression = expressions[0]
    value = (expression.text or "").strip()
    mode = expression.tag.removeprefix(f"{{{BPMN}}}")
    prefix, separator, kind = expression.get(f"{{{XSI}}}type", "tExpression").rpartition(":")
    if (len(expression) or kind not in {"tExpression", "tFormalExpression"}
            or separator and reference_namespaces.get(expression, {}).get(prefix) != BPMN):
        raise ValueError("Unsupported BPMN timer expression")
    if kind == "tFormalExpression":
        if expression.get("language", language) != XPATH:
            raise ValueError("A formal BPMN timer requires XPath")
        if "language" in expression.attrib:
            return {"timer_expression": {"mode": mode, "expression": value}}
        # Preserve bare ISO literals from modelers that omit the language on a formal timer.
        try:
            {"timeDate": parse_timer_date, "timeDuration": parse_duration, "timeCycle": parse_cycle}[mode](value)
        except ValueError:
            return {"timer_expression": {"mode": mode, "expression": value}}
    if expression.tag == f"{{{BPMN}}}timeDuration":
        if not preserve_duration and (match := re.fullmatch(r"PT([0-9]{1,8})S", value)) and 1 <= int(match[1]) <= 31_536_000:
            return {"delay_seconds": int(match[1])}
        return {"time_duration": value}
    if expression.tag == f"{{{BPMN}}}timeCycle":
        return {"time_cycle": value}
    if expression.tag == f"{{{BPMN}}}timeDate" and value:
        if match := re.fullmatch(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}", value):
            return {"date_variable": match[1]}
        return {"at": value}
    raise ValueError("Unsupported BPMN timer expression")


def read_bpmn_xml(xml: str) -> tuple[ET.Element, dict[ET.Element, dict[str, str]]]:
    if len(xml.encode("utf-8")) > 2_000_000 or re.search(r"<!\s*(DOCTYPE|ENTITY)", xml, re.IGNORECASE):
        raise ValueError("BPMN exceeds the XML limit or contains forbidden entities")
    try:
        root, reference_namespaces = _xml_with_reference_namespaces(xml)
    except ET.ParseError as error:
        raise ValueError("Invalid BPMN XML") from error
    if root.tag != f"{{{BPMN}}}definitions":
        raise ValueError("BPMN definitions namespace is required")
    # A foreign extension's unqualified "id" attribute need not have XML Schema type ID.
    namespaces = {BPMN, DI, DD, DC, GALARIS}
    xml_ids = [element.attrib["id"] for element in root.iter()
        if "id" in element.attrib and element.tag.split("}", 1)[0].removeprefix("{") in namespaces]
    if len(xml_ids) != len(set(xml_ids)):
        raise ValueError("BPMN XML identifiers must be globally unique")
    return root, reference_namespaces


def _read_node_config(element: ET.Element) -> tuple[dict[str, Any], bool]:
    config = element.find(f"{{{BPMN}}}extensionElements/{{{GALARIS}}}config")
    content: Any = json.loads(config.text or "{}") if config is not None else {}
    if not isinstance(content, dict):
        raise ValueError("BPMN execution configuration must be a JSON object")
    return cast(dict[str, Any], content), config is not None


def declared_process_execution(process: ET.Element) -> bool | None:
    if process.get("processType") == "Public":
        return False
    declaration = process.get("isExecutable")
    return None if declaration is None else declaration.strip(" \t\r\n") in {"true", "1"}


def select_bpmn_process(root: ET.Element, requested: str | None = None) -> ET.Element:
    processes = root.findall(f"{{{BPMN}}}process")
    selection = requested if requested is not None else root.get(f"{{{GALARIS}}}processRef")
    if selection is not None:
        selected = next((process for process in processes if process.get("id") == selection), None)
        if selected is None:
            raise ValueError(f"Unknown BPMN process: {selection}")
        return selected
    if len(processes) == 1:
        return processes[0]
    executable = [process for process in processes if declared_process_execution(process) is True]
    if len(executable) == 1:
        return executable[0]
    if not processes:
        raise ValueError("No BPMN process is available for execution")
    raise ValueError("Select a BPMN process: " + ", ".join(process.attrib.get("id", "") for process in processes))


def process_is_executable(xml: str) -> bool:
    root, _ = read_bpmn_xml(xml)
    return declared_process_execution(select_bpmn_process(root)) is True


def _expanded_reference(value: str, element: ET.Element,
                        reference_namespaces: dict[ET.Element, dict[str, str]]) -> tuple[str, str | None]:
    prefix, separator, name = value.strip().rpartition(":")
    return name, reference_namespaces.get(element, {}).get(prefix) if separator else None


def _read_declared_event_item(item: ET.Element | None, family: str, identity: str,
                              declarations: BpmnDeclarations) -> EventItem:
    return read_event_item(item, family=family, identity=identity,
        expanded_ref=lambda value, element: _expanded_reference(value, element, declarations.references),
        schema_imports=declarations.schema_imports_for(item) if item is not None else {})


def _read_signal(declaration: ET.Element, namespace: str, declarations: BpmnDeclarations) -> SignalDefinition:
    identity = declaration.get("id", "")
    item = None
    if (structure := declaration.get("structureRef")) is not None:
        item = _read_declared_event_item(declarations.resolve(structure, declaration, "itemDefinition"), "Signal", identity, declarations)
    return SignalDefinition(reference=SignalReference(namespace=namespace, id=identity), name=declaration.get("name"), item=item)


def signal_catalogue(xml: str, *, sources: BpmnSources | None = None) -> tuple[str | None, list[SignalDefinition]]:
    from .bpmn_imports import BpmnDeclarations

    root, references = read_bpmn_xml(xml)
    namespace = root.get("targetNamespace")
    signals: list[SignalDefinition] = []
    elements = root.findall(f"{{{BPMN}}}signal")
    if namespace and elements:
        declarations = BpmnDeclarations(xml, root, references, sources)
        for element in elements:
            try:
                signal = _read_signal(element, namespace, declarations)
            except ValueError:
                continue  # Preserve unsupported declarations in the document, outside the editor's executable choices.
            signals.append(signal)
    return namespace, signals


def compile_bpmn(xml: str, *, process_ref: str | None = None, sources: BpmnSources | None = None) -> Workflow:
    return compile_bpmn_with_execution_declaration(xml, process_ref=process_ref, sources=sources)[0]


def compile_bpmn_with_execution_declaration(xml: str, *, process_ref: str | None = None,
                                            sources: BpmnSources | None = None) -> tuple[Workflow, bool | None]:
    from .bpmn_document_ports import restore_document_ports
    from .bpmn_imports import BpmnDeclarations

    root, reference_namespaces = read_bpmn_xml(xml)
    selected_process = select_bpmn_process(root, process_ref)
    if len(root.findall(f"{{{BPMN}}}process")) == 1:
        restore_document_ports(selected_process, bpmn=f"{{{BPMN}}}", galaris=f"{{{GALARIS}}}")
    declarations = BpmnDeclarations(xml, root, reference_namespaces, sources)
    bpmn = f"{{{BPMN}}}"
    collaboration = None
    if (reference := selected_process.get("definitionalCollaborationRef")) is not None:
        collaboration = declarations.resolve(reference, selected_process)
        if collaboration is None or collaboration.tag not in {bpmn + "collaboration", bpmn + "globalConversation"}:
            raise ValueError(f"Unknown BPMN defining Collaboration: {reference}")
    process_properties = {element.get("id", ""): element for element in selected_process.findall(bpmn + "property")}
    property_bindings: dict[str, EventProperty] = {}
    namespace = root.get("targetNamespace")

    def expanded_ref(value: str, element: ET.Element) -> tuple[str, str | None]:
        return _expanded_reference(value, element, reference_namespaces)

    def link_reference(element: ET.Element) -> LinkReference:
        value = element.text or ""
        identity, declared = expanded_ref(value, element)
        if not identity or ":" in value and declared is None:
            raise ValueError("A BPMN Link reference requires an identifier and a declared namespace prefix")
        reference_namespace = declared if declared is not None else declarations.namespace_of(element)
        if reference_namespace is not None and reference_namespace != namespace:
            return QualifiedLinkReference(namespace=reference_namespace, id=identity)
        return identity

    def read_link(definition: ET.Element, identity: str, *, shared: bool) -> LinkDefinition:
        targets = definition.findall(bpmn + "target")
        if len(targets) > 1:
            raise ValueError(f"{identity}: a Link definition permits only one target reference")
        declared = declarations.namespace_of(definition)
        return LinkDefinition(name=definition.get("name", ""), id=definition.get("id"),
            sources=[link_reference(source) for source in definition.findall(bpmn + "source")],
            target=link_reference(targets[0]) if targets else None,
            shared=shared, namespace=declared if declared != namespace else None)

    def resolve_item(reference: str, owner: ET.Element) -> ET.Element | None:
        return declarations.resolve(reference, owner, "itemDefinition")

    def read_item(item: ET.Element | None, family: str, identity: str) -> EventItem:
        return _read_declared_event_item(item, family, identity, declarations)

    def subject_of(element: ET.Element) -> tuple[EventItem, str | None]:
        item = resolve_item(element.get("itemSubjectRef", ""), element)
        datatype = read_item(item, "I/O", element.get("id", ""))
        assert item is not None
        declared = declarations.namespace_of(item)
        return datatype, declared if declared != namespace else None

    process_io = read_io_specification(selected_process, bpmn, subject_of)
    spec = selected_process.find(bpmn + "ioSpecification")
    process_ports = ({element.attrib["id"]: element for element in spec if element.tag in {bpmn + "dataInput", bpmn + "dataOutput"}}
        if spec is not None else {})
    process_data = {**process_properties, **process_ports}
    if process_io is not None:
        for port in [*process_io.inputs, *process_io.outputs]:
            property_bindings[port.id] = EventProperty(ref=port.id, name=port.name, variable=port.name, item=port.item)

    def remember(prop: EventProperty) -> None:
        if property_bindings.setdefault(prop.ref, prop) != prop:
            raise ValueError(f"Conflicting BPMN data declaration: {prop.ref}")

    def read_variable(reference: str, scope_data: dict[str, ET.Element]) -> tuple[EventProperty, str | None]:
        element = scope_data.get(reference)
        if element is None:
            raise ValueError(f"Unknown BPMN data association reference: {reference}")
        item, declared = subject_of(element)
        name = element.get("name") or reference
        binding = EventProperty(ref=reference, name=name, variable=element.get(f"{{{GALARIS}}}variable", name), item=item)
        remember(binding)
        return binding, declared

    def read_counter_properties(scope_data: dict[str, ET.Element]) -> list[CallVariable]:
        properties: list[CallVariable] = []
        for reference in scope_data:
            if reference in process_ports:
                continue
            binding, item_namespace = read_variable(reference, scope_data)
            properties.append(CallVariable(binding=binding, item_namespace=item_namespace))
        return properties

    call_loop_variables: list[EventProperty] = []
    collection_owners: dict[str, str] = {}

    def read_message(declaration: ET.Element | None, identity: str) -> tuple[MessageDefinition, ET.Element]:
        if declaration is None:
            raise ValueError(f"{identity}: unknown BPMN Message reference")
        declared_namespace = declarations.namespace_of(declaration)
        if not declared_namespace:
            raise ValueError(f"{identity}: a BPMN Message requires a target namespace")
        return MessageDefinition(reference=MessageReference(namespace=declared_namespace, id=declaration.attrib["id"]),
            name=declaration.get("name")), declaration

    def check_message_operation(owner: ET.Element, message: ET.Element, identity: str) -> BpmnEventReference | None:
        reference = owner.get("operationRef")
        location = owner
        if (child := owner.find(bpmn + "operationRef")) is not None:
            reference, location = child.text or "", child
        if reference is None:
            return None
        operation = declarations.resolve(reference, location, "operation")
        if operation is None:
            raise ValueError(f"{identity}: unknown BPMN Message operation {reference!r}")
        if not any(declarations.resolve(port.text or "", port, "message") is message
                   for kind in ("inMessageRef", "outMessageRef") for port in operation.findall(bpmn + kind)):
            raise ValueError(f"{identity}: the BPMN operation does not declare this Message")
        namespace = declarations.namespace_of(operation)
        assert namespace is not None
        return BpmnEventReference(namespace=namespace, id=operation.attrib["id"])

    def event_message(definition: ET.Element, identity: str) -> tuple[MessageDefinition, ET.Element, BpmnEventReference | None]:
        reference = definition.get("messageRef", "")
        declared = declarations.resolve(reference, definition, "message")
        if declared is None and ":" in reference:
            _, reference_namespace = _expanded_reference(reference, definition, declarations.references)
            if reference_namespace != declarations.namespace_of(definition):
                raise ValueError(f"{identity}: unknown BPMN Message reference {reference!r} in its reference namespace")
        message, declaration = read_message(declared, identity)
        return message, declaration, check_message_operation(definition, declaration, identity)

    def event_definition_identity(entry: ET.Element, definition: ET.Element) -> tuple[str | None, BpmnEventReference | None]:
        identity = definition.get("id")
        if entry is definition:
            return identity, None
        declared = declarations.namespace_of(definition)
        assert declared is not None and identity is not None
        return None, BpmnEventReference(namespace=declared, id=identity)

    def read_multiple_catch(event: ET.Element, entries: list[ET.Element],
                            scope_data: dict[str, ET.Element]) -> list[MultipleStartTrigger]:
        identity = event.get("id", "")
        definitions = [_resolve_event_definition(event, entry, declarations) for entry in entries]
        timer_tag = bpmn + "timerEventDefinition"
        payload_triggers = sum(definition.tag != timer_tag for definition in definitions)
        ports = event.findall(bpmn + "dataOutput")
        links = event.findall(bpmn + "dataOutputAssociation")
        output_set = event.find(bpmn + "outputSet")
        port_ids = [port.get("id", "") for port in ports]
        destinations = {source.text.strip(): link for link in links
            if (source := link.find(bpmn + "sourceRef")) is not None and source.text is not None}
        implicit = [link for link in links if link.find(bpmn + "sourceRef") is None]
        if (ports and len(ports) != payload_triggers or len(links) != len(ports)
                or not destinations.keys() <= set(port_ids) or len(destinations) + len(implicit) != len(links)
                or output_set is not None and (any(child.tag != bpmn + "dataOutputRefs" for child in output_set)
                    or sorted((child.text or "").strip() for child in output_set) != sorted(port_ids))):
            raise ValueError(f"{identity}: a Multiple Catch Event needs one ordered data output and association per trigger when it carries data")
        triggers: list[MultipleStartTrigger] = []
        data_ports = iter(ports)
        unbound_links = iter(implicit)
        for entry, definition in zip(entries, definitions, strict=True):
            definition_id, reference = event_definition_identity(entry, definition)
            if definition.tag == timer_tag:
                timer = TimerSettings.model_validate(read_timer_config(definition, reference_namespaces,
                    declarations.language_of(definition), preserve_duration=True))
                triggers.append(TimerEventAlternative(timer=timer, definition_id=definition_id, definition_ref=reference))
                continue
            operation = None
            addressed: MessageDefinition | SignalDefinition
            if definition.tag == bpmn + "messageEventDefinition":
                addressed, declaration, operation = event_message(definition, identity)
                family = "Message"
            elif definition.tag == bpmn + "signalEventDefinition":
                addressed, declaration = event_signal(definition, identity)
                family = "Signal"
            else:
                raise ValueError(f"{identity}: unsupported BPMN Multiple Catch Event trigger")
            binding = None
            if ports:
                port = next(data_ports)
                link = destinations[port.get("id", "")] if port.get("id", "") in destinations else next(unbound_links)
                payload = ET.Element(event.tag, {"id": identity})
                payload.extend((port, link))
                binding = read_event_data(payload, declaration, scope_data, bpmn=bpmn, sending=False, event=True, family=family,
                    resolve_item=resolve_item, read_item=read_item, expanded_ref=expanded_ref,
                    expression_language=declarations.language_of(event), reference_namespaces=reference_namespaces,
                    variable_namespace=f"{{{GALARIS}}}")
            if isinstance(addressed, MessageDefinition):
                triggers.append(MessageEventAlternative(message=addressed, operation_ref=operation, data=binding,
                    definition_id=definition_id, definition_ref=reference))
            else:
                triggers.append(SignalEventAlternative(signal=addressed, data=binding, definition_id=definition_id, definition_ref=reference))
        return triggers

    def read_multiple_results(event: ET.Element, entries: list[ET.Element], scope_data: dict[str, ET.Element]) -> list[MultipleEventResult]:
        identity = event.get("id", "")
        terminal = event.tag == bpmn + "endEvent"
        label = "Multiple End Event" if terminal else "Intermediate Multiple Throw Event"
        definitions = [_resolve_event_definition(event, entry, declarations) for entry in entries]
        terminate_tag = bpmn + "terminateEventDefinition"
        cancel_tag = bpmn + "cancelEventDefinition"
        compensate_tag = bpmn + "compensateEventDefinition"
        link_tag = bpmn + "linkEventDefinition"
        if not terminal and any(definition.tag in {cancel_tag, terminate_tag, bpmn + "errorEventDefinition"} for definition in definitions):
            raise ValueError(f"{identity}: Error, Cancel and Terminate require an End Event")
        data_results = sum(definition.tag not in {cancel_tag, terminate_tag, compensate_tag, link_tag} for definition in definitions)
        ports = event.findall(bpmn + "dataInput")
        links = event.findall(bpmn + "dataInputAssociation")
        destinations = {link.findtext(bpmn + "targetRef", "").strip(): link for link in links}
        input_set = event.find(bpmn + "inputSet")
        port_ids = [port.get("id", "") for port in ports]
        if (ports and len(ports) != data_results or len(links) != len(ports) or set(destinations) != set(port_ids)
                or input_set is not None and (any(child.tag != bpmn + "dataInputRefs" for child in input_set)
                    or sorted((child.text or "").strip() for child in input_set) != sorted(port_ids))):
            raise ValueError(f"{identity}: a {label} needs one ordered data input and association per result that can carry data")
        results: list[MultipleEventResult] = []
        data_ports = iter(ports)
        for entry, definition in zip(entries, definitions, strict=True):
            if definition.tag == link_tag and not terminal:
                results.append(MultipleLinkResult(link=read_link(definition, identity, shared=entry is not definition)))
                continue
            if definition.tag == compensate_tag:
                results.append(MultipleEndCompensation(compensation=read_compensation_event(event, definition, identity, shared=entry is not definition)))
                continue
            definition_id, reference = event_definition_identity(entry, definition)
            if definition.tag in {cancel_tag, terminate_tag}:
                if len(definition) or set(definition.attrib) - {"id"}:
                    raise ValueError(f"{identity}: invalid BPMN Cancel or Terminate Event Definition")
                if definition.tag == cancel_tag:
                    results.append(MultipleEndCancel(cancel=True, definition_id=definition_id, definition_ref=reference))
                else:
                    results.append(MultipleEndTerminate(terminate=True, definition_id=definition_id, definition_ref=reference))
                continue
            operation = None
            if definition.tag == bpmn + "messageEventDefinition":
                addressed, declaration, operation = event_message(definition, identity)
                family = "Message"
            elif definition.tag == bpmn + "signalEventDefinition":
                addressed, declaration = event_signal(definition, identity)
                family = "Signal"
            elif definition.tag == bpmn + "escalationEventDefinition":
                escalation, declaration = read_escalation_event(event, definition, identity, shared=entry is not definition)
                if escalation.escalation is None or escalation.code is None:
                    raise ValueError(f"{identity}: a {label} requires a declared Escalation code")
                addressed = escalation.escalation
                family = "Escalation"
            elif definition.tag == bpmn + "errorEventDefinition":
                addressed, declaration = read_error_event(definition, identity)
                family = "Error"
            else:
                raise ValueError(f"{identity}: unsupported BPMN {label} result")
            binding = None
            if ports:
                port = next(data_ports)
                payload = ET.Element(event.tag, {"id": identity})
                payload.extend((port, destinations[port.get("id", "")]))
                binding = read_event_data(payload, declaration, scope_data, bpmn=bpmn, sending=True, event=True,
                    family=family,
                    resolve_item=resolve_item, read_item=read_item, expanded_ref=expanded_ref,
                    expression_language=declarations.language_of(event), reference_namespaces=reference_namespaces,
                    variable_namespace=f"{{{GALARIS}}}")
            if isinstance(addressed, MessageDefinition):
                results.append(MessageEventAlternative(message=addressed, definition_id=definition_id, definition_ref=reference,
                    operation_ref=operation, data=binding))
            elif isinstance(addressed, SignalDefinition):
                results.append(SignalEventAlternative(signal=addressed, definition_id=definition_id, definition_ref=reference, data=binding))
            elif isinstance(addressed, BpmnEscalationDefinition):
                results.append(MultipleEndEscalation(escalation=addressed, definition_id=definition_id, definition_ref=reference, data=binding))
            else:
                results.append(MultipleEndError(error=addressed, definition_id=definition_id, definition_ref=reference, data=binding))
        return results

    def event_signal(definition: ET.Element, identity: str) -> tuple[SignalDefinition, ET.Element]:
        declaration = declarations.resolve(definition.get("signalRef", ""), definition, "signal")
        declared_namespace = declarations.namespace_of(declaration) if declaration is not None else None
        if declaration is None or not declared_namespace:
            raise ValueError(f"{identity}: a Signal Event requires a local BPMN Signal declaration or a resolved BPMN import")
        return _read_signal(declaration, declared_namespace, declarations), declaration

    def read_escalation_event(event: ET.Element, definition: ET.Element, identity: str, *, shared: bool | None = None
                              ) -> tuple[EscalationEvent, ET.Element | None]:
        if len(definition) or set(definition.attrib) - {"id", "escalationRef"}:
            raise ValueError(f"{identity}: unsupported BPMN Escalation Event Definition")
        escalation = None
        declared = None
        if (ref := definition.get("escalationRef")) is not None:
            declared = declarations.resolve(ref, definition, "escalation")
            address = declarations.namespace_of(declared) if declared is not None else None
            if declared is None or not address or not declared.get("id"):
                raise ValueError(f"{identity}: unknown BPMN Escalation declaration")
            structure = declared.get("structureRef")
            item = read_item(resolve_item(structure, declared), "Escalation", identity) if structure is not None else None
            escalation = BpmnEscalationDefinition(reference=BpmnEventReference(namespace=address, id=declared.attrib["id"]),
                name=declared.get("name"), code=declared.get("escalationCode"), item=item)
        definition_id = definition.get("id")
        if not (shared if shared is not None else event.find(bpmn + "eventDefinitionRef") is not None):
            return EscalationEvent(escalation=escalation, id=definition_id), declared
        namespace = declarations.namespace_of(definition)
        if not namespace or not definition_id:
            raise ValueError(f"{identity}: invalid BPMN Escalation Event Definition reference")
        return EscalationEvent(escalation=escalation, reference=BpmnEventReference(namespace=namespace, id=definition_id)), declared

    def read_compensation_event(event: ET.Element, definition: ET.Element, identity: str, *, shared: bool | None = None) -> CompensationEvent:
        flag = definition.get("waitForCompletion", "true").strip()
        if len(definition) or set(definition.attrib) - {"id", "activityRef", "waitForCompletion"} or flag not in {"true", "false", "1", "0"}:
            raise ValueError(f"{identity}: invalid BPMN Compensation Event Definition")
        activity = definition.get("activityRef")
        if activity is not None:
            activity = _local_reference(activity, definition, namespace, declarations.references)
        definition_id = definition.get("id")
        if not (shared if shared is not None else event.find(bpmn + "eventDefinitionRef") is not None):
            return CompensationEvent(id=definition_id, activity=activity, wait_for_completion=flag in {"true", "1"})
        declared = declarations.namespace_of(definition)
        if not declared or not definition_id:
            raise ValueError(f"{identity}: invalid BPMN Compensation Event Definition reference")
        return CompensationEvent(reference=BpmnEventReference(namespace=declared, id=definition_id), activity=activity,
            wait_for_completion=flag in {"true", "1"})

    def read_cancel_event(event: ET.Element, definition: ET.Element, identity: str) -> CancelEvent:
        if len(definition) or set(definition.attrib) - {"id"}:
            raise ValueError(f"{identity}: invalid BPMN Cancel Event Definition")
        definition_id = definition.get("id")
        if event.find(bpmn + "eventDefinitionRef") is None:
            return CancelEvent(id=definition_id)
        declared = declarations.namespace_of(definition)
        if not declared or not definition_id:
            raise ValueError(f"{identity}: invalid BPMN Cancel Event Definition reference")
        return CancelEvent(reference=BpmnEventReference(namespace=declared, id=definition_id))

    def read_completion_rule(rule: ET.Element, identity: str, scope_data: dict[str, ET.Element]) -> MultiInstanceRule:
        if (set(rule.attrib) - {"id"} or [child.tag for child in rule] != [bpmn + "condition", bpmn + "event"]):
            raise ValueError(f"{identity}: a Complex behavior requires a condition and an implicit BPMN throw event")
        expression, event = rule
        condition = read_formal_expression(expression, label=f"{identity}: a Complex behavior condition",
            default_language=declarations.language_of(expression), expanded_ref=expanded_ref, reference_namespaces=reference_namespaces)
        if set(event.attrib) - {"id", "name"} or any(child.tag not in {
                bpmn + name for name in ("dataInput", "dataInputAssociation", "inputSet", "signalEventDefinition",
                    "messageEventDefinition", "errorEventDefinition", "escalationEventDefinition", "eventDefinitionRef")
        } for child in event):
            raise ValueError(f"{identity}: unsupported Complex behavior throw event")
        definition = _read_event_definition(event, declarations)
        families = {bpmn + family + "EventDefinition": family for family in ("signal", "message", "error", "escalation")}
        if definition is None or (family := families.get(definition.tag)) is None:
            raise ValueError(f"{identity}: a Complex behavior requires a BPMN Signal, Message, Error or Escalation throw")
        if family == "escalation":
            escalation, declaration = read_escalation_event(event, definition, identity)
            if escalation.escalation is None:
                raise ValueError(f"{identity}: a Complex behavior Escalation throw requires a declared BPMN Escalation")
            data = read_event_data(event, declaration, scope_data, bpmn=bpmn, sending=True, event=True, family="Escalation",
                resolve_item=resolve_item, read_item=read_item, expanded_ref=expanded_ref, expression_language=declarations.language_of(event),
                reference_namespaces=reference_namespaces, variable_namespace=f"{{{GALARIS}}}")
            return MultiInstanceEscalationRule(id=rule.get("id"), condition=condition, event_id=event.get("id"),
                event_name=event.get("name"), definition_id=escalation.id, definition_ref=escalation.reference,
                escalation=escalation.escalation, data=data)
        reference = None
        definition_id = definition.get("id")
        if event.find(bpmn + "eventDefinitionRef") is not None:
            declared = declarations.namespace_of(definition)
            assert declared is not None and definition_id is not None
            reference = BpmnEventReference(namespace=declared, id=definition_id)
            definition_id = None
        if len(definition) or set(definition.attrib) - {"id", family + "Ref"}:
            raise ValueError(f"{identity}: unsupported Complex behavior {family.title()} Event Definition")
        attributes: dict[str, object] = {"id": rule.get("id"), "condition": condition, "event_id": event.get("id"), "event_name": event.get("name"),
            "definition_id": definition_id, "definition_ref": reference}
        if family == "error":
            declaration = declarations.resolve(definition.get("errorRef", ""), definition, "error")
            code = error_code(definition)
            declared = declarations.namespace_of(declaration) if declaration is not None else None
            if code is None or declaration is None or not declared or not declaration.get("id"):
                raise ValueError(f"{identity}: a Complex behavior Error throw requires a declared BPMN Error")
            if declaration.get("structureRef") is not None or any(event.find(bpmn + tag) is not None
                    for tag in ("dataInput", "dataInputAssociation", "inputSet")):
                raise ValueError(f"{identity}: unsupported Complex behavior Error event data")
            error = BpmnErrorDefinition(reference=BpmnEventReference(namespace=declared, id=declaration.attrib["id"]),
                code=code, name=declaration.get("name"))
            return MultiInstanceErrorRule.model_validate({**attributes, "error": error})
        if family == "signal":
            addressed, declaration = event_signal(definition, identity)
        else:
            addressed, declaration, _ = event_message(definition, identity)
        data = read_event_data(event, declaration, scope_data, bpmn=bpmn, sending=True, event=True, family=family.title(),
            resolve_item=resolve_item, read_item=read_item, expanded_ref=expanded_ref, expression_language=declarations.language_of(event),
            reference_namespaces=reference_namespaces, variable_namespace=f"{{{GALARIS}}}")
        attributes["data"] = data
        if isinstance(addressed, SignalDefinition):
            return MultiInstanceSignalRule.model_validate({**attributes, "signal": addressed})
        return MultiInstanceMessageRule.model_validate({**attributes, "message": addressed})

    def read_notification(marker: ET.Element, identity: str, scope_data: dict[str, ET.Element]) -> MultiInstanceBehavior | None:
        behavior = marker.get("behavior", "All")
        references = {"oneBehaviorEventRef", "noneBehaviorEventRef"} & marker.attrib.keys()
        if behavior == "All" and not references:
            return None
        if behavior == "Complex" and not references:
            rules = [read_completion_rule(rule, identity, scope_data) for rule in marker.findall(bpmn + "complexBehaviorDefinition")]
            return MultiInstanceComplexBehavior(behavior="Complex", rules=rules, properties=read_counter_properties(scope_data))
        if behavior not in {"One", "None"}:
            raise ValueError(f"{identity}: unsupported multi-instance notification behavior")
        attribute = "oneBehaviorEventRef" if behavior == "One" else "noneBehaviorEventRef"
        selected = cast(Literal["One", "None"], behavior)
        if not references:
            return MultiInstanceNotification(behavior=selected)
        if references != {attribute}:
            raise ValueError(f"{identity}: multi-instance behavior {behavior} requires {attribute}")
        definition = declarations.resolve(marker.attrib[attribute], marker, "signalEventDefinition")
        declared = declarations.namespace_of(definition) if definition is not None else None
        if definition is None or not declared:
            raise ValueError(f"{identity}: multi-instance notification requires a declared Signal Event Definition")
        signal, _ = event_signal(definition, identity)
        return MultiInstanceNotification(behavior=selected,
            event=BpmnEventReference(namespace=declared, id=definition.attrib["id"]), signal=signal)

    def task_message(task: ET.Element, identity: str, endpoint: str) -> tuple[MessageDefinition, ET.Element]:
        ref = task.get("messageRef")
        if ref is not None:
            message, declaration = read_message(declarations.resolve(ref, task, "message"), identity)
            check_message_operation(task, declaration, identity)
            return message, declaration
        flow_refs: set[ET.Element] = set()
        for flow in declarations.message_flows_for(task, endpoint, collaboration=collaboration):
            if (reference := flow.get("messageRef")) is not None:
                flow_refs.add(read_message(declarations.resolve(reference, flow, "message"), identity)[1])
        if len(flow_refs) != 1:
            raise ValueError(f"{identity}: a Message Task requires one explicit Message or a unique Message on its flows")
        message, declaration = read_message(next(iter(flow_refs)), identity)
        check_message_operation(task, declaration, identity)
        return message, declaration

    def error_code(definition: ET.Element) -> str | None:
        if len(definition) or set(definition.attrib) - {"id", "errorRef"}:
            raise ValueError("Unsupported BPMN error event data")
        ref = definition.get("errorRef")
        if ref is None:
            return None
        declaration = declarations.resolve(ref, definition, "error")
        code = declaration.get("errorCode") if declaration is not None else None
        if not code:
            raise ValueError("BPMN event refers to an unknown error code")
        return code

    def read_error_event(definition: ET.Element, identity: str) -> tuple[BpmnErrorDefinition, ET.Element]:
        code = error_code(definition)
        declaration = declarations.resolve(definition.get("errorRef", ""), definition, "error")
        declared = declarations.namespace_of(declaration) if declaration is not None else None
        if code is None or declaration is None or not declared or not declaration.get("id"):
            raise ValueError(f"{identity}: a Multiple End Event requires a declared BPMN Error code")
        structure = declaration.get("structureRef")
        item = read_item(resolve_item(structure, declaration), "Error", identity) if structure is not None else None
        return BpmnErrorDefinition(reference=BpmnEventReference(namespace=declared, id=declaration.attrib["id"]),
            code=code, name=declaration.get("name"), item=item), declaration
    positions: dict[str, tuple[float, float]] = {}
    visible_markers: set[str] = set()
    widths: dict[str, float] = {}
    routes: dict[str, list[DiagramPoint]] = {}
    process_ids = {element.get("id") for element in selected_process.iter()}
    planes = list(root.iter(f"{{{DI}}}BPMNPlane"))
    process_id = selected_process.get("id")

    def representation(element: ET.Element) -> str | None:
        prefix, separator, name = element.get("bpmnElement", "").rpartition(":")
        return name if not separator or reference_namespaces.get(element, {}).get(prefix) == namespace else None

    planes.sort(key=lambda plane: representation(plane) != process_id)
    seen_shapes: set[str] = set()
    for shape in (shape for plane in planes for shape in plane.findall(f"{{{DI}}}BPMNShape")):
        identity = representation(shape)
        if identity not in process_ids or not identity or identity in seen_shapes:
            continue
        seen_shapes.add(identity)
        if shape.get("isMarkerVisible") in {"true", "1"}:
            visible_markers.add(identity)
        bounds = shape.find(f"{{{DC}}}Bounds")
        if bounds is not None:
            positions[identity] = (float(bounds.get("x", "0")), float(bounds.get("y", "0")))
            if shape.get(DI_EDITOR_LAYOUT) == "true":
                widths[identity] = float(bounds.attrib["width"])
    for plane in planes:
        for edge in plane.findall(f"{{{DI}}}BPMNEdge"):
            identity = representation(edge)
            if identity and identity in process_ids and identity not in routes and edge.get(DI_EDITOR_LAYOUT) == "true":
                routes[identity] = [DiagramPoint(x=float(point.attrib["x"]), y=float(point.attrib["y"]))
                    for point in edge.findall(f"{{{DD}}}waypoint")]

    declared_collections: set[str] = set()
    used_collections: set[str] = set()
    has_complex_event_data = any(rule.find(f"{bpmn}event/{bpmn}dataInput") is not None
        for rule in selected_process.iter(bpmn + "complexBehaviorDefinition"))

    embedded_tags = {bpmn + tag for tag in EMBEDDED_ACTIVITY_TAGS}
    local_property_elements = {prop.get("id", ""): prop for subprocess in selected_process.iter() if subprocess.tag in embedded_tags
        for prop in subprocess.findall(bpmn + "property")}

    def parse(element: ET.Element, visible_collections: dict[str, ET.Element], inherited_data: dict[str, ET.Element],
              inherited_tokens: str | None = None) -> Workflow:
        settings = element.find(f"{{{BPMN}}}extensionElements/{{{GALARIS}}}workflow")
        props: dict[str, Any] = json.loads(settings.text or "{}") if settings is not None else {}
        token_semantics = props.setdefault("token_semantics", "galaris" if settings is not None else (inherited_tokens or "bpmn"))
        if process_data or local_property_elements or process_io is not None or has_complex_event_data:
            props.setdefault("schema_version", "galaris.bpmn/v2")
        local_properties = ({prop.get("id", ""): prop for prop in element.findall(bpmn + "property")}
            if element is not selected_process else {})
        scope_data = {**inherited_data, **local_properties}
        bindings = [CallVariable(binding=binding, item_namespace=item_namespace) for reference in local_properties
            for binding, item_namespace in [read_variable(reference, scope_data)]]
        local_collections = {item.get("id", ""): item for item in element.findall(f"{{{BPMN}}}dataObject")}
        collection_owners.update({ref: "" if element is selected_process else element.get("id", "") for ref in local_collections})
        declared_collections.update(local_collections)
        collections = {**visible_collections, **local_collections}

        def read_call_collection(reference: str) -> tuple[CallVariable, str | None]:
            if reference in scope_data:
                binding, item_namespace = read_variable(reference, scope_data)
                return CallVariable(binding=binding, item_namespace=item_namespace), None
            collection = collections.get(reference)
            if (collection is None or collection.get("isCollection") not in {"true", "1"}
                    or set(collection.attrib) - {"id", "name", "isCollection", "itemSubjectRef"} or len(collection)):
                raise ValueError(f"Unknown BPMN Call Activity collection: {reference}")
            item, item_namespace = subject_of(collection)
            name = collection.get("name") or reference
            binding = EventProperty(ref=reference, name=name, variable=name, item=item)
            call_loop_variables.append(binding)
            used_collections.add(reference)
            return CallVariable(binding=binding, item_namespace=item_namespace), collection_owners[reference]

        nodes: list[dict[str, Any]] = []
        flows: list[Flow] = []
        expressions: dict[str, ET.Element] = {}
        gateway_outputs: dict[str, list[str]] = {}
        routing_defaults: dict[str, str | None] = {}
        directions: dict[str, str] = {}
        expression_language = root.get("expressionLanguage", XPATH)
        for child in element:
            tag = child.tag.removeprefix(f"{{{BPMN}}}")
            if tag in {"extensionElements", "documentation", "laneSet", "dataObject", "property"}:
                continue
            if tag in {"ioSpecification", "correlationSubscription"} and element is selected_process:
                continue
            if tag in {"multiInstanceLoopCharacteristics", "standardLoopCharacteristics"} and element.tag in embedded_tags:
                continue  # Parsed as a property of the enclosing activity.
            if tag == "sequenceFlow":
                condition = child.find(f"{{{BPMN}}}conditionExpression")
                identity = child.get("id", "")
                if condition is not None:
                    expressions[identity] = condition
                loop_return = child.find(f"{{{BPMN}}}extensionElements/{{{GALARIS}}}loopReturn")
                foreach_branch = child.findtext(f"{{{BPMN}}}extensionElements/{{{GALARIS}}}foreachBranch")
                called_start = child.findtext(f"{{{BPMN}}}extensionElements/{{{GALARIS}}}calledStartEvent")
                flows.append(Flow.model_validate(dict(id=identity, source=child.get("sourceRef", ""), target=child.get("targetRef", ""),
                    condition=condition.text if condition is not None else None,
                    loop_return=LoopReturn.model_validate_json(loop_return.text or "{}") if loop_return is not None else None,
                    foreach_branch=foreach_branch, called_start_event_id=called_start.strip() if called_start is not None else None,
                    waypoints=routes.get(identity))))
                continue
            if tag == "association":
                source = _local_reference(child.get("sourceRef", ""), child, namespace, reference_namespaces)
                target = _local_reference(child.get("targetRef", ""), child, namespace, reference_namespaces)
                if child.get("associationDirection", "None") not in {"One", "None"}:
                    raise ValueError("A Compensation Association must point to the compensation activity")
                identity = child.get("id") or source[:235] + "__compensation"
                flows.append(Flow(id=identity, source=source, target=target, compensation_association=True,
                    waypoints=routes.get(identity)))
                continue
            embedded = child.tag in embedded_tags
            if tag not in _TAGS and not embedded:
                raise ValueError(f"Unsupported BPMN element: {tag}")
            event_subprocess = embedded and child.get("triggeredByEvent", "false") in {"true", "1"}
            transaction = TransactionSettings(method=child.get("method")) if tag == "transaction" else None
            identity = child.get("id", "")
            compensation_flag = child.get("isForCompensation", "false").strip()
            if compensation_flag not in {"true", "false", "1", "0"}:
                raise ValueError(f"{identity}: invalid BPMN isForCompensation attribute")
            properties, has_config = _read_node_config(child)
            synchronization_data = properties.pop("synchronization", None)
            synchronization = Synchronization.model_validate(synchronization_data) if synchronization_data is not None else None
            call_data = None
            called_element = None
            global_task = None
            performer = None
            marker = child.find(bpmn + "multiInstanceLoopCharacteristics")
            collection_loop = marker is not None and any(marker.find(bpmn + ref) is not None
                for ref in ("loopDataInputRef", "loopDataOutputRef"))
            spec = child.find(bpmn + "ioSpecification") if tag == "callActivity" else None
            typed_collection = collection_loop and spec is not None and any(port.get("itemSubjectRef") for port in spec)
            if tag == "callActivity" and (called := child.get("calledElement")) is not None:
                called_element = _called_element(called, reference_namespaces[child])
                explicit = properties.get("process_code")
                registered = called_element.namespace == GALARIS and called_element.native_code() is not None
                target = (declarations.resolve(called, child) if not registered
                    and not (isinstance(explicit, str) and explicit.strip()) else None)
                if target is not None and (task_namespace := declarations.namespace_of(target)) is not None:
                    def performer_expression(expression: ET.Element) -> EventExpression:
                        return read_formal_expression(expression, label=f"{identity}: BPMN Human Performer",
                            default_language=declarations.language_of(expression), expanded_ref=expanded_ref,
                            reference_namespaces=reference_namespaces)

                    global_task = read_global_task(target, bpmn, task_namespace, local=target in root, read_item=subject_of,
                        read_expression=performer_expression)
                    if global_task is not None and (global_task.script is not None
                            or global_task.kind in {"globalUserTask", "globalBusinessRuleTask"}):
                        props.setdefault("schema_version", "galaris.bpmn/v2")
                    if global_task is not None and global_task.kind == "globalUserTask":
                        performer = read_human_performer(child, bpmn, performer_expression)
            if tag == "callActivity" and (not collection_loop or typed_collection):
                def read_mapping(transformation: ET.Element | None, assignments: list[ET.Element]) -> AssociationMapping:
                    return read_association_mapping(transformation, assignments, bpmn=bpmn,
                        label=f"{identity}: a BPMN Call Activity data association", expression_language=expression_language,
                        expanded_ref=expanded_ref, reference_namespaces=reference_namespaces)

                call_data = read_call_data(child, bpmn, subject_of, lambda reference: read_variable(reference, scope_data), read_mapping,
                    loop_marker=marker if typed_collection else None, read_collection=read_call_collection)
                if call_data is not None:
                    for loop in call_data.collections:
                        item = loop.item
                        call_loop_variables.append(EventProperty(ref=item.id, name=item.name, variable=item.name, item=item.item))
            multi_instance = _read_multi_instance(child, collections, used_collections, expression_language, reference_namespaces,
                lambda: read_counter_properties(scope_data), lambda owner, key: read_notification(owner, key, scope_data), call_data)
            standard_loop = _read_standard_loop(child, root.get("expressionLanguage", XPATH))
            service_kind = properties.pop("activity_kind", None)
            if embedded:
                default_kind = "for" if multi_instance is not None or standard_loop is not None else "subprocess"
                kind = properties.pop("loop_kind", default_kind)
            else:
                kind = _TAGS[tag]
            if service_kind is not None:
                if (tag, service_kind) not in {("serviceTask", "rest"), ("scriptTask", "code"), ("scriptTask", "python"), ("exclusiveGateway", "foreach")}:
                    raise ValueError("Unsupported service activity kind")
                kind = service_kind
            activity_default = None
            if kind in ACTIVITY_KINDS or embedded and not event_subprocess:
                default = child.get("default")
                activity_default = default.strip() if default is not None else None
                routing_defaults[identity] = activity_default
            exclusive = inclusive = complex_gateway = None
            standard_exclusive = kind == "if" and (settings is None or not has_config
                or "gatewayDirection" in child.attrib or "default" in child.attrib)
            if standard_exclusive or kind in {"inclusive", "complex"}:
                identity = child.get("id", "")
                default = child.get("default")
                default_flow = default.strip() if default is not None else None
                if standard_exclusive:
                    exclusive = ExclusiveGateway(default_flow=default_flow, marker_visible=identity in visible_markers)
                elif kind == "inclusive":
                    inclusive = ConditionalGateway(default_flow=default_flow)
                else:
                    expressions_found = child.findall(bpmn + "activationCondition")
                    if len(expressions_found) > 1:
                        raise ValueError(f"{identity}: a complex gateway allows one activationCondition")
                    activation = read_formal_expression(expressions_found[0], label=f"{identity}: BPMN Complex Gateway",
                        default_language=expression_language, expanded_ref=expanded_ref,
                        reference_namespaces=reference_namespaces) if expressions_found else None
                    complex_gateway = ComplexGateway(default_flow=default_flow, activation=activation)
                routing_defaults[identity] = default_flow
                direction = child.get("gatewayDirection", "Unspecified").strip()
                if direction != "Unspecified":
                    directions[identity] = direction
                gateway_outputs[identity] = [
                    _local_reference(ref.text or "", ref, namespace, reference_namespaces)
                    for ref in child.findall(f"{{{BPMN}}}outgoing")]
            if "default" in child.attrib and identity not in routing_defaults:
                raise ValueError(f"{identity}: only an activity or a conditional gateway can have a default flow")
            if tag == "parallelGateway" and (settings is None or token_semantics == "galaris"
                    and child.get("gatewayDirection") in {"Converging", "Mixed"}):
                properties["join_mode"] = "all"
            gateway_type = child.get("eventGatewayType", "Exclusive") if tag == "eventBasedGateway" else "Exclusive"
            if gateway_type not in {"Exclusive", "Parallel"}:
                raise ValueError(f"{identity}: invalid Event-Based Gateway type")
            message = None
            message_data = None
            signal_data = None
            signal = None
            completion_signal = None
            event_declaration = None
            link_event = None
            escalation_event = None
            escalation_data = None
            compensation_event = None
            cancel_event = None
            instantiate = False
            if kind in {"receive_task", "event_choice"}:
                flag = child.get("instantiate", "false").strip()
                if flag not in {"true", "false", "1", "0"}:
                    label = "Receive Task" if kind == "receive_task" else "Event-Based Gateway"
                    raise ValueError(f"{identity}: invalid {label} instantiate attribute")
                instantiate = flag in {"true", "1"}
            if kind in MESSAGE_TASK_KINDS:
                if child.get("implementation", "##unspecified") != "##unspecified":
                    raise ValueError(f"{identity}: external Message Task implementations are unsupported")
                message, event_declaration = task_message(child, identity, "sourceRef" if kind == "send_task" else "targetRef")
            catch_definitions = _event_definitions(child) if tag in {"intermediateCatchEvent", "boundaryEvent"} else []
            throw_definitions = _event_definitions(child) if tag in {"endEvent", "intermediateThrowEvent"} else []
            if tag == "intermediateThrowEvent" and len(throw_definitions) > 1:
                kind = "multiple_throw"
            elif tag in {"intermediateCatchEvent", "intermediateThrowEvent"} and len(catch_definitions) < 2:
                definition = _read_event_definition(child, declarations)
                if definition is None:
                    if tag == "intermediateCatchEvent":
                        raise ValueError(f"{identity}: an intermediate catch event requires an event definition")
                    kind = "event_none"
                elif definition.tag == f"{{{BPMN}}}linkEventDefinition":
                    kind = "link_catch" if tag == "intermediateCatchEvent" else "link_throw"
                    link_event = read_link(definition, identity, shared=child.find(bpmn + "eventDefinitionRef") is not None)
                elif definition.tag == f"{{{BPMN}}}messageEventDefinition":
                    kind = "event_wait" if tag == "intermediateCatchEvent" else "message_throw"
                    definition_message, event_declaration, _ = event_message(definition, identity)
                    if kind == "event_wait" and "event_name" in properties:
                        properties["event_name"] = definition_message.name
                    else:
                        message = definition_message
                elif definition.tag == f"{{{BPMN}}}signalEventDefinition":
                    kind = "signal_catch" if tag == "intermediateCatchEvent" else "signal_throw"
                    signal, event_declaration = event_signal(definition, identity)
                elif tag == "intermediateThrowEvent" and definition.tag == bpmn + "escalationEventDefinition":
                    kind = "escalation_throw"
                    escalation_event, event_declaration = read_escalation_event(child, definition, identity)
                elif tag == "intermediateThrowEvent" and definition.tag == bpmn + "compensateEventDefinition":
                    kind = "compensation_throw"
                    compensation_event = read_compensation_event(child, definition, identity)
                elif tag == "intermediateCatchEvent" and definition.tag == f"{{{BPMN}}}timerEventDefinition":
                    properties.update(read_timer_config(definition, reference_namespaces, declarations.language_of(definition),
                        preserve_duration="time_duration" in properties))
                else:
                    raise ValueError("Unsupported intermediate event definition")
            cancel_activity = True
            if tag == "boundaryEvent":
                definition = _read_event_definition(child, declarations) if len(catch_definitions) == 1 else None
                cancel = child.get("cancelActivity", "true").strip()
                if not catch_definitions or cancel not in {"true", "false", "1", "0"}:
                    raise ValueError("A boundary event needs an event definition and a valid cancelActivity flag")
                cancel_activity = cancel in {"true", "1"}
                if definition is None:
                    kind = "multiple_boundary"
                elif definition.tag == f"{{{BPMN}}}timerEventDefinition":
                    kind = "timer_boundary"
                    properties.update(read_timer_config(definition, reference_namespaces, declarations.language_of(definition),
                        preserve_duration="time_duration" in properties))
                elif definition.tag == f"{{{BPMN}}}messageEventDefinition":
                    kind = "message_boundary"
                    message, event_declaration, _ = event_message(definition, identity)
                elif definition.tag == f"{{{BPMN}}}signalEventDefinition":
                    kind = "signal_boundary"
                    if definition.get("signalRef") is not None:
                        signal, event_declaration = event_signal(definition, identity)
                    else:
                        if len(definition) or set(definition.attrib) - {"id"}:
                            raise ValueError(f"{identity}: unsupported default multi-instance Signal Definition")
                        if child.find(bpmn + "eventDefinitionRef") is None:
                            completion_signal = CompletionSignalBoundary(id=definition.get("id"))
                        else:
                            declared = declarations.namespace_of(definition)
                            if not declared or not (definition_id := definition.get("id")):
                                raise ValueError(f"{identity}: invalid default Signal Event Definition reference")
                            completion_signal = CompletionSignalBoundary(reference=BpmnEventReference(namespace=declared, id=definition_id))
                elif definition.tag == bpmn + "escalationEventDefinition":
                    kind = "escalation_boundary"
                    escalation_event, event_declaration = read_escalation_event(child, definition, identity)
                elif definition.tag == bpmn + "compensateEventDefinition":
                    kind = "compensation_boundary"
                    compensation_event = read_compensation_event(child, definition, identity)
                elif definition.tag == bpmn + "cancelEventDefinition":
                    kind = "cancel_boundary"
                    cancel_event = read_cancel_event(child, definition, identity)
                elif definition.tag == f"{{{BPMN}}}errorEventDefinition" and cancel_activity:
                    if (code := error_code(definition)) is not None:
                        properties["error_code"] = code
                else:
                    raise ValueError("Unsupported BPMN boundary event definition")
                identity = child.get("id", "")
                flows.append(Flow(id=properties.pop("boundary_flow", identity[:240] + "__attached"),
                    source=_local_reference(child.get("attachedToRef", ""), child, namespace, reference_namespaces), target=identity))
            x, y = positions.get(child.get("id", ""), (0, 0))
            selection = child.find(f"{{{BPMN}}}extensionElements/{{{GALARIS}}}variables")
            references: dict[str, Any] = json.loads(selection.text or "{}") if selection is not None else {}
            if call_data is not None:
                references.update(inputs=call_data.input_variables, outputs=call_data.output_variables)
            start_event = None
            start_interrupting = True
            parallel_multiple = False
            start_triggers: list[MultipleStartTrigger] = []
            catch_triggers: list[MultipleStartTrigger] = []
            start_definitions = _event_definitions(child) if tag == "startEvent" else []
            if start_definitions:
                if element.tag in embedded_tags and element.get("triggeredByEvent") not in {"true", "1"}:
                    raise ValueError("A triggered Start Event in a subprocess requires an event subprocess")
                interrupting = child.get("isInterrupting", "true").strip()
                if interrupting not in {"true", "false", "1", "0"}:
                    raise ValueError("Invalid BPMN isInterrupting attribute")
                if element.tag in embedded_tags:
                    start_interrupting = interrupting in {"true", "1"}
            if len(start_definitions) > 1 or len(catch_definitions) > 1:
                parallel = child.get("parallelMultiple", "false").strip()
                if parallel not in {"true", "false", "1", "0"}:
                    raise ValueError(f"{identity}: invalid BPMN parallelMultiple attribute")
                parallel_multiple = parallel in {"true", "1"}
                triggers = read_multiple_catch(child, start_definitions or catch_definitions, scope_data)
                if start_definitions:
                    start_event, start_triggers = "multiple", triggers
                else:
                    catch_triggers = triggers
                    if tag == "intermediateCatchEvent":
                        kind = "event_wait"
                for trigger in triggers:
                    if (binding := trigger.data) is not None:
                        for prop in binding.properties:
                            remember(prop)
                        references["outputs"] = list(dict.fromkeys([*references.get("outputs", []), *(prop.variable for prop in binding.properties)]))
                        props.setdefault("schema_version", "galaris.bpmn/v2")
            elif start_definitions:
                definition = _resolve_event_definition(child, start_definitions[0], declarations)
                if definition.tag == f"{{{BPMN}}}errorEventDefinition":
                    start_event = "error"
                    if (code := error_code(definition)) is not None:
                        properties["error_code"] = code
                elif definition.tag == f"{{{BPMN}}}timerEventDefinition":
                    start_event = "timer"
                    properties.update(read_timer_config(definition, reference_namespaces, declarations.language_of(definition),
                        preserve_duration="time_duration" in properties))
                elif definition.tag == f"{{{BPMN}}}messageEventDefinition":
                    start_event = "message"
                    message, event_declaration, _ = event_message(definition, identity)
                elif definition.tag == f"{{{BPMN}}}signalEventDefinition":
                    start_event = "signal"
                    signal, event_declaration = event_signal(definition, identity)
                elif definition.tag == bpmn + "escalationEventDefinition":
                    start_event = "escalation"
                    escalation_event, event_declaration = read_escalation_event(child, definition, identity)
                elif definition.tag == bpmn + "compensateEventDefinition":
                    start_event = "compensation"
                    start_interrupting = False
                    compensation_event = read_compensation_event(child, definition, identity)
                else:
                    raise ValueError("Unsupported BPMN start event definition")
            end_event = None
            results: list[MultipleEventResult] = []
            if len(throw_definitions) > 1:
                if tag == "endEvent":
                    end_event = "multiple"
                results = read_multiple_results(child, throw_definitions, scope_data)
                for result in results:
                    if (binding := result.data) is not None:
                        for prop in binding.properties:
                            remember(prop)
                        references["inputs"] = list(dict.fromkeys([*references.get("inputs", []), *(prop.variable for prop in binding.properties)]))
                        props.setdefault("schema_version", "galaris.bpmn/v2")
            elif tag == "endEvent" and throw_definitions:
                definition = _resolve_event_definition(child, throw_definitions[0], declarations)
                if definition.tag == f"{{{BPMN}}}terminateEventDefinition" and not len(definition) and not set(definition.attrib) - {"id"}:
                    end_event = "terminate"
                elif definition.tag == f"{{{BPMN}}}errorEventDefinition" and (code := error_code(definition)) is not None:
                    end_event = "error"
                    properties["error_code"] = code
                elif definition.tag == bpmn + "escalationEventDefinition":
                    end_event = "escalation"
                    escalation_event, event_declaration = read_escalation_event(child, definition, identity)
                elif definition.tag == bpmn + "compensateEventDefinition":
                    end_event = "compensation"
                    compensation_event = read_compensation_event(child, definition, identity)
                elif definition.tag == bpmn + "cancelEventDefinition":
                    end_event = "cancel"
                    cancel_event = read_cancel_event(child, definition, identity)
                elif definition.tag == f"{{{BPMN}}}messageEventDefinition":
                    end_event = "message"
                    message, event_declaration, _ = event_message(definition, identity)
                elif definition.tag == f"{{{BPMN}}}signalEventDefinition":
                    end_event = "signal"
                    signal, event_declaration = event_signal(definition, identity)
                else:
                    raise ValueError(f"{child.get('id', '')}: unsupported BPMN end event definition")
            if process_io is not None and element is selected_process:
                if tag == "startEvent" and start_event is None:
                    references["inputs"] = [port.name for port in process_io.inputs]
                if tag == "endEvent" and end_event is None:
                    references["outputs"] = [port.name for port in process_io.outputs]
            sending = kind in {"send_task", "message_throw", "signal_throw", "escalation_throw"} or end_event in {"message", "signal", "escalation"}
            if message is not None:
                assert event_declaration is not None
                message_data = read_event_data(child, event_declaration, scope_data,
                    bpmn=bpmn, sending=sending, event=kind not in MESSAGE_TASK_KINDS, family="Message",
                    resolve_item=resolve_item, read_item=read_item, expanded_ref=expanded_ref,
                    expression_language=expression_language, reference_namespaces=reference_namespaces, variable_namespace=f"{{{GALARIS}}}")
            elif signal is not None or completion_signal is not None:
                signal_data = read_event_data(child, event_declaration, scope_data,
                    bpmn=bpmn, sending=sending, event=True, family="Signal", resolve_item=resolve_item, read_item=read_item,
                    expanded_ref=expanded_ref, expression_language=expression_language, reference_namespaces=reference_namespaces,
                    variable_namespace=f"{{{GALARIS}}}")
            elif escalation_event is not None:
                escalation_data = read_event_data(child, event_declaration, scope_data,
                    bpmn=bpmn, sending=sending, event=True, family="Escalation", resolve_item=resolve_item, read_item=read_item,
                    expanded_ref=expanded_ref, expression_language=expression_language, reference_namespaces=reference_namespaces,
                    variable_namespace=f"{{{GALARIS}}}")
            if binding := message_data or signal_data or escalation_data:
                direction = "inputs" if sending else "outputs"
                for prop in binding.properties:
                    remember(prop)
                references[direction] = list(dict.fromkeys([*references.get(direction, []), *(prop.variable for prop in binding.properties)]))
                if binding.transformation is not None:
                    props.setdefault("schema_version", "galaris.bpmn/v2")
            nodes.append({**references, "id": child.get("id", ""), "kind": kind, "title": child.get("name", ""),
                "config": properties, "x": x, "y": y, "diagram_width": widths.get(child.get("id", "")),
                "body": parse(child, collections, scope_data, token_semantics) if embedded else None,
                "multi_instance": multi_instance, "standard_loop": standard_loop, "end_event": end_event, "escalation_event": escalation_event,
                "end_results": results if tag == "endEvent" else [],
                "throw_results": results if kind == "multiple_throw" else [],
                "compensation_event": compensation_event, "cancel_event": cancel_event, "transaction": transaction,
                "is_for_compensation": compensation_flag in {"true", "1"},
                "called_element": called_element, "call_data": call_data, "global_task": global_task, "human_performer": performer,
                "message": message,
                "signal": signal,
                "completion_signal": completion_signal,
                "message_data": message_data,
                "signal_data": signal_data,
                "escalation_data": escalation_data,
                "link_event": link_event,
                "exclusive_gateway": exclusive, "inclusive_gateway": inclusive, "complex_gateway": complex_gateway,
                "synchronization": synchronization,
                "default_flow": activity_default,
                "event_subprocess": event_subprocess, "start_event": start_event, "start_interrupting": start_interrupting,
                "start_triggers": start_triggers, "catch_triggers": catch_triggers, "parallel_multiple": parallel_multiple,
                "cancel_activity": cancel_activity, "instantiate": instantiate,
                "parallel_event_gateway": gateway_type == "Parallel"})
        outgoing: dict[str, dict[str, Flow]] = {key: {} for key in gateway_outputs}
        for flow in flows:
            if flow.source in outgoing:
                outgoing[flow.source][flow.id] = flow
            if flow.source not in routing_defaults or (expression := expressions.get(flow.id)) is None:
                continue
            if flow.id != routing_defaults[flow.source]:
                value = expression.get(f"{{{XSI}}}type")
                prefix, separator, kind = (value or "tFormalExpression").rpartition(":")
                if (len(expression) or set(expression.attrib) - {"id", f"{{{XSI}}}type", "language"}
                        or kind != "tFormalExpression" or separator and reference_namespaces[expression].get(prefix) != BPMN
                        or expression.get("language", expression_language) != XPATH or not (expression.text or "").strip()):
                    raise ValueError(f"{flow.id}: the sequence flow requires a formal XPath condition")
            flow.condition = expression.text or ""
        ordered: dict[str, Iterator[Flow]] = {}
        if directions:
            incoming = {key: 0 for key in directions}
            for flow in flows:
                if flow.target in incoming:
                    incoming[flow.target] += 1
            for key, direction in directions.items():
                if _gateway_direction(incoming[key], len(outgoing[key])) != direction:
                    raise ValueError(f"{key}: gatewayDirection {direction} does not match the sequence flows")
        for key, sequence in gateway_outputs.items():
            if sequence:
                if len(sequence) != len(outgoing[key]) or set(sequence) != outgoing[key].keys():
                    raise ValueError(f"{key}: outgoing references must list each outgoing sequence flow once")
                ordered[key] = iter([outgoing[key][ref] for ref in sequence])
        flows = [next(ordered[flow.source]) if flow.source in ordered else flow for flow in flows]
        if call_loop_variables:
            props.setdefault("schema_version", "galaris.bpmn/v2")
        if element is selected_process and (process_data or local_property_elements or call_loop_variables):
            if (process_data.keys() | local_property_elements.keys() != property_bindings.keys()
                or len({binding.variable for binding in property_bindings.values()}) != len(property_bindings)):
                raise ValueError("BPMN process data declarations require unique variable bindings")
            variables = [Variable.model_validate(variable) for variable in props.get("variables", [])]
            names = {variable.name for variable in variables}
            for binding in [*property_bindings.values(), *call_loop_variables]:
                if binding.variable not in names:
                    variables.append(Variable(name=binding.variable, type=binding.item.variable_type, nullable=False))
                    names.add(binding.variable)
            props["variables"] = variables
        if element is selected_process:
            props["io_specification"] = process_io
        workflow = Workflow.model_validate({**props, "nodes": nodes, "flows": flows, "local_properties": bindings})
        for node in workflow.nodes:
            synchronization = node.synchronization
            gateway = node.complex_gateway
            if synchronization is None or gateway is None:
                continue
            expected = synchronization.activation(workflow.incoming(node.id))
            if gateway.activation == EventExpression(expression=expected):
                gateway.activation = None
            for flow in workflow.outgoing(node.id):
                if flow.condition == SYNCHRONIZATION_OUTPUT:
                    flow.condition = None
        return workflow

    graph = parse(selected_process, {}, process_data)
    if declared_collections - used_collections:
        raise ValueError("Standalone BPMN data objects are not supported by the executable profile")
    return validate_graph(graph), declared_process_execution(selected_process)


def to_bpmn(graph: Workflow, code: str = "workflow", *, reserved_ids: set[str] | None = None,
            target_namespace: str | None = None, retained_messages: dict[str, str | None] | None = None,
            retained_items: dict[str, tuple[str, str | None, bool]] | None = None, retained_message_items: dict[str, str] | None = None,
            retained_schema_imports: dict[str, list[str]] | None = None,
            retained_links: dict[LinkReference, LinkDefinition] | None = None,
            retained_timer_events: dict[str, TimerSettings] | None = None,
            retained_signals: dict[str, tuple[str | None, str | None]] | None = None,
            retained_signal_events: dict[str, tuple[str, str] | None] | None = None,
            retained_message_events: dict[str, tuple[str, str, BpmnEventReference | None]] | None = None,
            retained_errors: dict[str, tuple[str, str | None, str | None]] | None = None,
            retained_error_events: dict[str, tuple[str, str]] | None = None,
            retained_escalations: dict[str, tuple[str | None, str | None, str | None]] | None = None,
            retained_escalation_events: dict[str, BpmnEventReference | None] | None = None,
            retained_compensation_events: dict[str, CompensationEvent] | None = None,
            retained_cancel_events: set[str] | None = None,
            retained_terminate_events: set[str] | None = None,
            retained_global_tasks: set[str] | None = None) -> str:
    validate_graph(graph)
    used = set(reserved_ids or ())
    messages: dict[MessageReference, MessageDefinition] = {}
    signals: dict[SignalReference, SignalDefinition] = {}
    signal_events: dict[BpmnEventReference, SignalReference | None] = {}
    timer_events: dict[BpmnEventReference, TimerSettings] = {}
    message_events: dict[BpmnEventReference, tuple[MessageReference, BpmnEventReference | None]] = {}
    errors: dict[BpmnEventReference, BpmnErrorDefinition] = {}
    error_events: dict[BpmnEventReference, BpmnEventReference] = {}
    escalations: dict[BpmnEventReference, BpmnEscalationDefinition] = {}
    escalation_events: dict[BpmnEventReference, BpmnEventReference | None] = {}
    compensation_events: dict[BpmnEventReference, CompensationEvent] = {}
    cancel_events: set[BpmnEventReference] = set()
    terminate_events: set[BpmnEventReference] = set()
    properties: dict[str, EventProperty] = {}
    property_namespaces: dict[str, str] = {}
    local_property_refs: set[str] = set()
    data_objects: dict[str, tuple[CallVariable, str]] = {}
    ports: set[str] = set()
    items: dict[str, EventItem] = {}
    message_items: dict[str, str] = {}
    shared_links: dict[LinkReference, LinkDefinition] = {}
    condition_namespaces: set[str] = set()
    global_tasks: dict[str, GlobalTask] = {}
    process_ports: set[str] = set()

    def collect_compensation(event: CompensationEvent) -> None:
        if (reference := event.reference) is not None and compensation_events.setdefault(reference, event) != event:
            raise ValueError(f"Conflicting BPMN Compensation Event Definition: {reference.id}")

    def collect_item(item: EventItem) -> None:
        if items.setdefault(item.item_ref, item) != item:
            raise ValueError(f"Conflicting BPMN ItemDefinition: {item.item_ref}")

    def collect_property(prop: EventProperty) -> None:
        if prop.ref not in process_ports and prop.ref not in local_property_refs and properties.setdefault(prop.ref, prop) != prop:
            raise ValueError(f"Conflicting BPMN Property: {prop.ref}")

    def collect_property_item(entry: CallVariable) -> None:
        if entry.item_namespace is None:
            collect_item(entry.binding.item)
        elif property_namespaces.setdefault(entry.binding.ref, entry.item_namespace) != entry.item_namespace:
            raise ValueError(f"Conflicting BPMN ItemDefinition: {entry.binding.ref}")

    def collect_signal(signal: SignalDefinition) -> None:
        if signals.setdefault(signal.reference, signal) != signal:
            raise ValueError(f"Conflicting BPMN Signal definition: {signal.reference.id}")
        if (item := signal.item) is not None:
            collect_item(item)

    def collect_signal_reference(event: BpmnEventReference, signal: SignalDefinition | None) -> None:
        reference = signal.reference if signal is not None else None
        if signal_events.setdefault(event, reference) != reference:
            raise ValueError(f"Conflicting BPMN Signal Event Definition: {event.id}")

    def collect_escalation(declaration: BpmnEscalationDefinition | None, event: BpmnEventReference | None) -> None:
        address = declaration.reference if declaration is not None else None
        if declaration is not None:
            if escalations.setdefault(declaration.reference, declaration) != declaration:
                raise ValueError(f"Conflicting BPMN Escalation declaration: {declaration.reference.id}")
            if declaration.item is not None:
                collect_item(declaration.item)
        if event is not None and escalation_events.setdefault(event, address) != address:
            raise ValueError(f"Conflicting BPMN Escalation Event Definition: {event.id}")

    def collect_error(error: BpmnErrorDefinition, event: BpmnEventReference | None) -> None:
        address = error.reference
        if errors.setdefault(address, error) != error:
            raise ValueError(f"Conflicting BPMN Error declaration: {address.id}")
        if error.item is not None:
            collect_item(error.item)
        if event is not None and error_events.setdefault(event, address) != address:
            raise ValueError(f"Conflicting BPMN Error Event Definition: {event.id}")

    def collect_message(message: MessageDefinition, binding: EventDataBinding | None) -> None:
        reference = message.reference
        if messages.setdefault(reference, message) != message:
            raise ValueError(f"Conflicting BPMN Message definition: {reference.id}")
        if binding is not None and message_items.setdefault(reference.id, binding.item_ref) != binding.item_ref:
            raise ValueError(f"Conflicting BPMN ItemDefinition for Message: {reference.id}")

    def collect_event_binding(binding: EventDataBinding, *, collect_ids: bool = True) -> None:
        for prop in binding.properties:
            collect_property(prop)
        if collect_ids:
            property_ids = {prop.ref for prop in binding.properties}
            for identity in binding.xml_ids:
                if identity in property_ids:
                    continue
                if identity in ports:
                    raise ValueError(f"BPMN identifier is already used: {identity}")
                ports.add(identity)
        for declaration in [binding.declaration(), *(prop.item for prop in binding.properties)]:
            collect_item(declaration)

    if spec := graph.io_specification:
        process_ports.update(port.id for port in [*spec.inputs, *spec.outputs])
        ports.update(spec.xml_ids)
        for port in [*spec.inputs, *spec.outputs]:
            if port.item_namespace is None:
                collect_item(port.item)
    bodies: list[Workflow] = []
    pending_bodies = [graph]
    while pending_bodies:
        body = pending_bodies.pop()
        bodies.append(body)
        pending_bodies.extend(node.body for node in body.nodes if node.body is not None)
        for prop in body.local_properties:
            local_property_refs.add(prop.binding.ref)
            collect_property_item(prop)
    for body in bodies:
        used.update(node.id for node in body.nodes)
        used.update(flow.id for flow in body.flows)
        for node in body.nodes:
            for result in [*node.multiple_results, *node.multiple_triggers]:
                if isinstance(result, MultipleLinkResult):
                    continue  # Collected with the other Link definitions below.
                if isinstance(result, MessageEventAlternative):
                    collect_message(result.message, result.data)
                    binding = (result.message.reference, result.operation_ref)
                    if (reference := result.definition_ref) is not None and message_events.setdefault(
                            reference, binding) != binding:
                        raise ValueError(f"Conflicting BPMN Message Event Definition: {reference.id}")
                elif isinstance(result, SignalEventAlternative):
                    collect_signal(result.signal)
                    if result.definition_ref is not None:
                        collect_signal_reference(result.definition_ref, result.signal)
                elif isinstance(result, TimerEventAlternative):
                    if (reference := result.definition_ref) is not None and target_namespace in {None, reference.namespace}:
                        if timer_events.setdefault(reference, result.timer) != result.timer:
                            raise ValueError(f"Conflicting BPMN Timer Event Definition: {reference.id}")
                elif isinstance(result, MultipleEndEscalation):
                    collect_escalation(result.escalation, result.definition_ref)
                elif isinstance(result, MultipleEndError):
                    collect_error(result.error, result.definition_ref)
                elif isinstance(result, MultipleEndCompensation):
                    collect_compensation(result.compensation)
                elif (reference := result.definition_ref) is not None and target_namespace in {None, reference.namespace}:
                    (cancel_events if isinstance(result, MultipleEndCancel) else terminate_events).add(reference)
                if result.definition_id is not None:
                    ports.add(result.definition_id)
                if result.data is not None:
                    collect_event_binding(result.data)
            if (event := node.escalation_event) is not None:
                collect_escalation(event.escalation, event.reference)
                if event.id is not None:
                    ports.add(event.id)
            if (compensation := node.compensation_event) is not None:
                collect_compensation(compensation)
                if compensation.id is not None:
                    ports.add(compensation.id)
            if (cancel := node.cancel_event) is not None:
                if cancel.reference is not None and target_namespace in {None, cancel.reference.namespace}:
                    cancel_events.add(cancel.reference)
                if cancel.id is not None:
                    ports.add(cancel.id)
            if (node.complex_gateway is not None and (activation := node.complex_gateway.activation) is not None
                    and activation.expression_ref is not None):
                ports.add(activation.expression_ref)
            if node.multi_instance is not None:
                ports.update(node.multi_instance.xml_ids)
                notice = node.multi_instance.notification
                if isinstance(notice, MultiInstanceNotification):
                    if notice.event is not None and notice.signal is not None:
                        collect_signal(notice.signal)
                        collect_signal_reference(notice.event, notice.signal)
                elif isinstance(notice, MultiInstanceComplexBehavior):
                    for prop in notice.properties:
                        collect_property(prop.binding)
                        collect_property_item(prop)
                    for rule in notice.rules:
                        if isinstance(rule, MultiInstanceSignalRule):
                            collect_signal(rule.signal)
                            if rule.definition_ref is not None:
                                collect_signal_reference(rule.definition_ref, rule.signal)
                        elif isinstance(rule, MultiInstanceMessageRule):
                            collect_message(rule.message, rule.data)
                            binding = (rule.message.reference, None)
                            if (event := rule.definition_ref) is not None and message_events.setdefault(event, binding) != binding:
                                raise ValueError(f"Conflicting BPMN Message Event Definition: {event.id}")
                        elif isinstance(rule, MultiInstanceEscalationRule):
                            collect_escalation(rule.escalation, rule.definition_ref)
                        else:
                            collect_error(rule.error, rule.definition_ref)
                        if rule.data is not None:
                            collect_event_binding(rule.data, collect_ids=False)
            if isinstance(node.multi_instance, MultiInstanceExpressionCardinality):
                for prop in node.multi_instance.properties:
                    collect_property(prop.binding)
                    collect_property_item(prop)
            if node.human_performer is not None:
                ports.update(node.human_performer.xml_ids)
            if (task := node.global_task) is not None and task.local:
                if global_tasks.setdefault(task.id, task) != task:
                    raise ValueError(f"Conflicting BPMN Global Task: {task.id}")
                if task.specification is not None:
                    for port in [*task.specification.inputs, *task.specification.outputs]:
                        if port.item_namespace is None:
                            collect_item(port.item)
            if call := node.call_data:
                ports.update(call.xml_ids)
                for port in [*call.specification.inputs, *call.specification.outputs]:
                    if port.item_namespace is None:
                        collect_item(port.item)
                loop_items = {loop.item.id for loop in call.collections}
                for loop in call.collections:
                    if loop.item.item_namespace is None:
                        collect_item(loop.item.item)
                    if loop.data_object_owner is not None:
                        reference = loop.collection.binding.ref
                        declaration = (loop.collection, loop.data_object_owner)
                        if data_objects.setdefault(reference, declaration) != declaration:
                            raise ValueError(f"Conflicting BPMN collection declaration: {reference}")
                for entry in call.scope_variables:
                    if entry.binding.ref not in loop_items and entry.binding.ref not in data_objects:
                        collect_property(entry.binding)
                    collect_property_item(entry)
            if (signal := node.signal) is not None:
                collect_signal(signal)
            if (completion_signal := node.completion_signal) is not None:
                if completion_signal.id is not None:
                    if completion_signal.id in ports:
                        raise ValueError(f"BPMN identifier is already used: {completion_signal.id}")
                    ports.add(completion_signal.id)
                if ((reference := completion_signal.reference) is not None
                        and target_namespace in {None, reference.namespace}):
                    collect_signal_reference(reference, None)
            if (link := node.link_definition) is not None and (reference := link.reference) is not None:
                if not link.shared:
                    assert isinstance(reference, str)
                    if reserved_ids is not None and reference in reserved_ids:
                        raise ValueError(f"BPMN identifier is already used: {reference}")
                    used.add(reference)
                elif shared_links.setdefault(reference, link) != link:
                    raise ValueError(f"Conflicting BPMN Link definition: {link.id}")
            if node.message is not None:
                collect_message(node.message, node.message_data)
            if binding := node.event_data:
                collect_event_binding(binding)

    new_tasks = [task for task in global_tasks.values() if task.id not in (retained_global_tasks or set())]
    for identity in [*properties, *local_property_refs, *ports, *data_objects, *(identity for task in new_tasks for identity in task.xml_ids)]:
        if identity in used:
            raise ValueError(f"BPMN identifier is already used: {identity}")
        used.add(identity)

    def identifier(base: str) -> str:
        candidate = base
        while candidate in used:
            candidate += "_"
        used.add(candidate)
        return candidate

    namespaces = ({reference.namespace for reference in messages} | {reference.namespace for reference in signals}
        | {reference.namespace for reference in signal_events} | {reference.namespace for reference in message_events}
        | {reference.namespace for reference in timer_events} | condition_namespaces
        | {reference.namespace for reference in errors} | {reference.namespace for reference in error_events}
        | {reference.namespace for reference in escalations} | {reference.namespace for reference in escalation_events}
        | {reference.namespace for reference in compensation_events}
        | {reference.namespace for reference in cancel_events}
        | {reference.namespace for reference in terminate_events}
        | {task.namespace for task in global_tasks.values()})
    namespace = target_namespace or next(iter(namespaces), GALARIS)
    if namespaces - {namespace}:
        raise ValueError("Use the BPMN XML model to edit qualified declarations across namespaces")
    root = ET.Element(f"{{{BPMN}}}definitions", {"targetNamespace": namespace})
    imports = {(datatype.namespace, location) for item in items.values() if (datatype := item.schema_type) is not None
        for location in datatype.locations if location not in (retained_schema_imports or {}).get(datatype.namespace, [])}
    for schema_namespace, location in sorted(imports):
        ET.SubElement(root, f"{{{BPMN}}}import", {"importType": XSD, "namespace": schema_namespace, "location": location})

    def write_link_reference(parent: ET.Element, tag: str, reference: LinkReference) -> None:
        identity, declared = (reference, namespace) if isinstance(reference, str) else (reference.id, reference.namespace)
        ET.SubElement(parent, f"{{{BPMN}}}{tag}", {"xmlns:link": declared}).text = "link:" + identity

    def write_link(parent: ET.Element, link: LinkDefinition) -> None:
        definition = ET.SubElement(parent, f"{{{BPMN}}}linkEventDefinition", {"name": link.name})
        if link.id is not None:
            definition.set("id", link.id)
        for source in link.sources:
            write_link_reference(definition, "source", source)
        if link.target is not None:
            write_link_reference(definition, "target", link.target)

    def write_link_event(parent: ET.Element, link: LinkDefinition) -> None:
        if link.shared:
            reference = link.reference
            assert reference is not None
            write_link_reference(parent, "eventDefinitionRef", reference)
        else:
            write_link(parent, link)

    for identity, link in shared_links.items():
        if retained_links is not None and identity in retained_links:
            if retained_links[identity] != link:
                raise ValueError(f"Conflicting BPMN Link definition: {link.id}")
            continue
        if not isinstance(identity, str):
            raise ValueError("Use the BPMN XML model to supply an imported Link definition")
        if identity in used:
            raise ValueError(f"BPMN identifier is already used: {identity}")
        used.add(identity)
        write_link(root, link)
    for item_ref, item in items.items():
        if retained_items is not None and item_ref in retained_items:
            if retained_items[item_ref] != item.contract:
                raise ValueError(f"Conflicting BPMN ItemDefinition structure: {item_ref}")
            continue
        if item_ref in used:
            raise ValueError(f"BPMN identifier is already used: {item_ref}")
        used.add(item_ref)
        structure, schema_namespace, collection = item.contract
        attributes = {"id": item_ref, "structureRef": "schema:" + structure, "xmlns:schema": schema_namespace}
        if collection:
            attributes["isCollection"] = "true"
        ET.SubElement(root, f"{{{BPMN}}}itemDefinition", attributes)
    for reference, message in messages.items():
        item_ref = message_items.get(reference.id)
        if retained_messages is not None and reference.id in retained_messages:
            if retained_messages[reference.id] != message.name:
                raise ValueError(f"Conflicting BPMN Message definition: {reference.id}")
            if item_ref is not None and (retained_message_items or {}).get(reference.id) != item_ref:
                raise ValueError(f"Conflicting BPMN ItemDefinition for Message: {reference.id}")
            continue
        if reference.id in used:
            raise ValueError(f"BPMN identifier is already used: {reference.id}")
        used.add(reference.id)
        attributes = {"id": reference.id}
        if message.name is not None:
            attributes["name"] = message.name
        if item_ref is not None:
            attributes.update({"itemRef": "item:" + item_ref, "xmlns:item": namespace})
        ET.SubElement(root, f"{{{BPMN}}}message", attributes)
    for reference, signal in signals.items():
        item_ref = signal.item.item_ref if signal.item is not None else None
        if retained_signals is not None and reference.id in retained_signals:
            if retained_signals[reference.id] != (signal.name, item_ref):
                raise ValueError(f"Conflicting BPMN Signal definition: {reference.id}")
            continue
        if reference.id in used:
            raise ValueError(f"BPMN identifier is already used: {reference.id}")
        used.add(reference.id)
        attributes = {"id": reference.id}
        if signal.name is not None:
            attributes["name"] = signal.name
        if item_ref is not None:
            attributes.update({"structureRef": "item:" + item_ref, "xmlns:item": namespace})
        ET.SubElement(root, f"{{{BPMN}}}signal", attributes)
    for event, reference in signal_events.items():
        address = (reference.namespace, reference.id) if reference is not None else None
        if retained_signal_events is not None and event.id in retained_signal_events:
            if retained_signal_events[event.id] != address:
                raise ValueError(f"Conflicting BPMN Signal Event Definition: {event.id}")
            continue
        if event.id in used:
            raise ValueError(f"BPMN identifier is already used: {event.id}")
        used.add(event.id)
        attributes = {"id": event.id}
        if reference is not None:
            attributes.update({"signalRef": "signal:" + reference.id, "xmlns:signal": reference.namespace})
        ET.SubElement(root, f"{{{BPMN}}}signalEventDefinition", attributes)
    def write_operation(definition: ET.Element, operation: BpmnEventReference | None) -> None:
        if operation is not None:
            ET.SubElement(definition, f"{{{BPMN}}}operationRef", {"xmlns:operation": operation.namespace}).text = (
                "operation:" + operation.id)

    def write_event_reference(parent: ET.Element, reference: BpmnEventReference) -> None:
        ET.SubElement(parent, f"{{{BPMN}}}eventDefinitionRef", {"xmlns:definition": reference.namespace}).text = (
            "definition:" + reference.id)

    def write_message_or_signal(parent: ET.Element, event: MessageEventAlternative | SignalEventAlternative) -> None:
        if event.definition_ref is not None:
            write_event_reference(parent, event.definition_ref)
            return
        family = "message" if isinstance(event, MessageEventAlternative) else "signal"
        reference = event.message.reference if isinstance(event, MessageEventAlternative) else event.signal.reference
        attributes = {f"{family}Ref": f"{family}:{reference.id}", f"xmlns:{family}": reference.namespace}
        if event.definition_id is not None:
            attributes["id"] = event.definition_id
        definition = ET.SubElement(parent, f"{{{BPMN}}}{family}EventDefinition", attributes)
        if isinstance(event, MessageEventAlternative):
            write_operation(definition, event.operation_ref)

    def write_multiple_event_data(parent: ET.Element, bindings: list[EventDataBinding], *, sending: bool) -> None:
        if not bindings:
            return
        bpmn_tag = f"{{{BPMN}}}"
        payload = ET.Element("payload")
        for binding in bindings:
            write_event_data(payload, binding, bpmn=bpmn_tag, namespace=namespace, sending=sending, event=True)
        port = bpmn_tag + ("dataInput" if sending else "dataOutput")
        set_tag = bpmn_tag + ("inputSet" if sending else "outputSet")
        parent.extend(payload.findall(port))
        parent.extend(payload.findall(port + "Association"))
        ET.SubElement(parent, set_tag).extend(payload.findall(set_tag + "/" + port + "Refs"))

    def write_timer_definition(parent: ET.Element, timer: TimerSettings, identity: str | None = None) -> None:
        bpmn_tag = f"{{{BPMN}}}"
        definition = ET.SubElement(parent, bpmn_tag + "timerEventDefinition", {"id": identity} if identity is not None else {})
        if (expression := timer.timer_expression) is not None:
            ET.SubElement(definition, bpmn_tag + expression.mode,
                {f"{{{XSI}}}type": "bpmn:tFormalExpression", "language": XPATH}).text = expression.expression
        elif timer.delay_seconds is not None or timer.time_duration is not None:
            ET.SubElement(definition, bpmn_tag + "timeDuration").text = timer.time_duration or f"PT{timer.delay_seconds}S"
        elif timer.time_cycle is not None:
            ET.SubElement(definition, bpmn_tag + "timeCycle").text = timer.time_cycle
        else:
            date = timer.at.isoformat() if timer.at is not None else "${" + str(timer.date_variable) + "}"
            ET.SubElement(definition, bpmn_tag + "timeDate").text = date

    for event, settings in timer_events.items():
        if retained_timer_events is not None and event.id in retained_timer_events:
            if retained_timer_events[event.id] != settings:
                raise ValueError(f"Conflicting BPMN Timer Event Definition: {event.id}")
            continue
        if event.id in used:
            raise ValueError(f"BPMN identifier is already used: {event.id}")
        used.add(event.id)
        write_timer_definition(root, settings, event.id)

    for event, (message_reference, operation) in message_events.items():
        if retained_message_events is not None and event.id in retained_message_events:
            if retained_message_events[event.id] != (message_reference.namespace, message_reference.id, operation):
                raise ValueError(f"Conflicting BPMN Message Event Definition: {event.id}")
            continue
        if event.id in used:
            raise ValueError(f"BPMN identifier is already used: {event.id}")
        used.add(event.id)
        definition = ET.SubElement(root, f"{{{BPMN}}}messageEventDefinition", {"id": event.id,
            "messageRef": "message:" + message_reference.id, "xmlns:message": message_reference.namespace})
        write_operation(definition, operation)
    error_ids = {code: identity for identity, (code, _, _) in (retained_errors or {}).items()}
    for address, error in errors.items():
        error_ids[error.code] = address.id
        item_ref = error.item.item_ref if error.item is not None else None
        if retained_errors is not None and address.id in retained_errors:
            if retained_errors[address.id] != (error.code, error.name, item_ref):
                raise ValueError(f"Conflicting BPMN Error declaration: {address.id}")
            continue
        if address.id in used:
            raise ValueError(f"BPMN identifier is already used: {address.id}")
        used.add(address.id)
        attributes = {"id": address.id, "errorCode": error.code}
        if error.name is not None:
            attributes["name"] = error.name
        if item_ref is not None:
            attributes.update({"structureRef": "item:" + item_ref, "xmlns:item": namespace})
        ET.SubElement(root, f"{{{BPMN}}}error", attributes)

    def write_error_definition(parent: ET.Element, identity: str | None, address: BpmnEventReference) -> None:
        attributes = {"errorRef": "error:" + address.id, "xmlns:error": address.namespace}
        if identity is not None:
            attributes["id"] = identity
        ET.SubElement(parent, f"{{{BPMN}}}errorEventDefinition", attributes)

    for event, address in error_events.items():
        if retained_error_events is not None and event.id in retained_error_events:
            if retained_error_events[event.id] != (address.namespace, address.id):
                raise ValueError(f"Conflicting BPMN Error Event Definition: {event.id}")
            continue
        if event.id in used:
            raise ValueError(f"BPMN identifier is already used: {event.id}")
        used.add(event.id)
        write_error_definition(root, event.id, address)

    def write_escalation(parent: ET.Element, identity: str | None, address: BpmnEventReference | None) -> None:
        attrs = {"id": identity} if identity is not None else {}
        if address is not None:
            attrs.update(escalationRef="escalation:" + address.id, **{"xmlns:escalation": address.namespace})
        ET.SubElement(parent, f"{{{BPMN}}}escalationEventDefinition", attrs)

    for address, escalation in escalations.items():
        item_ref = escalation.item.item_ref if escalation.item is not None else None
        if retained_escalations is not None and address.id in retained_escalations:
            if retained_escalations[address.id] != (escalation.code, escalation.name, item_ref):
                raise ValueError(f"Conflicting BPMN Escalation declaration: {address.id}")
            continue
        if address.id in used:
            raise ValueError(f"BPMN identifier is already used: {address.id}")
        used.add(address.id)
        attrs = {"id": address.id}
        if escalation.code is not None:
            attrs["escalationCode"] = escalation.code
        if escalation.name is not None:
            attrs["name"] = escalation.name
        if item_ref is not None:
            attrs["structureRef"] = "item:" + item_ref
            attrs["xmlns:item"] = namespace
        ET.SubElement(root, f"{{{BPMN}}}escalation", attrs)
    for event, address in escalation_events.items():
        if retained_escalation_events is not None and event.id in retained_escalation_events:
            if retained_escalation_events[event.id] != address:
                raise ValueError(f"Conflicting BPMN Escalation Event Definition: {event.id}")
            continue
        if event.id in used:
            raise ValueError(f"BPMN identifier is already used: {event.id}")
        used.add(event.id)
        write_escalation(root, event.id, address)

    def write_compensation(parent: ET.Element, definition: CompensationEvent, identity: str | None) -> None:
        attrs = {"id": identity} if identity is not None else {}
        if definition.activity is not None:
            attrs["activityRef"] = definition.activity
        if not definition.wait_for_completion:
            attrs["waitForCompletion"] = "false"
        ET.SubElement(parent, f"{{{BPMN}}}compensateEventDefinition", attrs)

    for address, definition in compensation_events.items():
        if (retained := (retained_compensation_events or {}).get(address.id)) is not None:
            if retained != definition:
                raise ValueError(f"Conflicting BPMN Compensation Event Definition: {address.id}")
            continue
        if address.id in used:
            raise ValueError(f"BPMN identifier is already used: {address.id}")
        used.add(address.id)
        write_compensation(root, definition, address.id)
    def write_end_control(parent: ET.Element, family: str, identity: str | None) -> None:
        ET.SubElement(parent, f"{{{BPMN}}}{family}EventDefinition", {"id": identity} if identity is not None else {})

    for family, events, retained_events in (("cancel", cancel_events, retained_cancel_events),
                                           ("terminate", terminate_events, retained_terminate_events)):
        for address in sorted(events, key=lambda reference: reference.id):
            if retained_events is not None and address.id in retained_events:
                continue
            if address.id in used:
                raise ValueError(f"BPMN identifier is already used: {address.id}")
            used.add(address.id)
            write_end_control(root, family, address.id)
    process_key = identifier("Process_" + code)
    for task in new_tasks:
        write_global_task(root, task, f"{{{BPMN}}}")
    process = ET.SubElement(root, f"{{{BPMN}}}process", {"id": process_key, "isExecutable": "true"})
    diagram = ET.SubElement(root, f"{{{DI}}}BPMNDiagram", {"id": identifier("Diagram")})
    plane = ET.SubElement(diagram, f"{{{DI}}}BPMNPlane", {"id": identifier("Plane"), "bpmnElement": process_key})
    def write_error(element: ET.Element, node: Node) -> None:
        attributes: dict[str, str] = {}
        if code := node.config.get("error_code"):
            if code not in error_ids:
                error_ids[code] = identifier("Error_" + node.id)
                root.insert(len(imports), ET.Element(f"{{{BPMN}}}error", {"id": error_ids[code], "errorCode": code}))
            attributes["errorRef"] = error_ids[code]
        ET.SubElement(element, f"{{{BPMN}}}errorEventDefinition", attributes)

    def diagram_bounds(workflow: Workflow, node: Node) -> tuple[float, float, float, float]:
        if workflow.synchronizes_all_inputs(node) or node.conditional_gateway is not None or node.kind == "event_choice":
            return node.x, node.y, 50, 50
        if node.kind not in ATTACHED_EVENT_KINDS:
            if (node.kind in PASS_THROUGH_EVENTS or node.kind in {"timer", "multiple_throw"} or node.start_event == "timer"
                    or node.escalation_event is not None or node.compensation_event is not None or node.cancel_event is not None
                    or node.signal is not None or node.message is not None and node.kind not in MESSAGE_TASK_KINDS):
                return node.x, node.y, 36, 36
            return node.x, node.y, node.diagram_width or 160, 70
        owner = workflow.node(workflow.incoming(node.id)[0].source)
        events = [flow.target for flow in workflow.outgoing(owner.id) if workflow.node(flow.target).kind in ATTACHED_EVENT_KINDS]
        offset = .75 if len(events) == 1 else (events.index(node.id) + 1) / (len(events) + 1)
        center = owner.x + (owner.diagram_width or 160) * offset
        return center - 18, owner.y + 52, 36, 36

    def write_property(parent: ET.Element, prop: EventProperty) -> None:
        attributes = {"id": prop.ref, "name": prop.name, "itemSubjectRef": "item:" + prop.item.item_ref,
            "xmlns:item": property_namespaces.get(prop.ref, namespace)}
        if prop.name != prop.variable:
            attributes[f"{{{GALARIS}}}variable"] = prop.variable
        ET.SubElement(parent, f"{{{BPMN}}}property", attributes)

    def write(parent: ET.Element, workflow: Workflow) -> None:
        returns: set[str] = _sequence_topology(workflow)[1] if workflow.token_semantics == "bpmn" else set()
        return_baseline = 0.0
        if returns:
            bounds = (diagram_bounds(workflow, node) for node in workflow.nodes)
            return_baseline = max(y + height for _, y, _, height in bounds) + 28
        activity_conditions: dict[str, float] = {}
        routed_activities: set[str] = set()
        for node in workflow.nodes:
            if not node.is_activity:
                continue
            conditions = [flow for flow in workflow.outgoing(node.id)
                if flow.condition is not None and flow.id != node.default_flow]
            if conditions or node.default_flow is not None:
                routed_activities.add(node.id)
            upper = (len(conditions) + 1) // 2
            for index, flow in enumerate(conditions):
                if index < upper:
                    activity_conditions[flow.id] = .13 + .24 * (index + 1) / (upper + 1)
                else:
                    activity_conditions[flow.id] = .63 + .24 * (index - upper + 1) / (len(conditions) - upper + 1)
        ext = parent.find(f"{{{BPMN}}}extensionElements")
        if ext is None:
            ext = ET.SubElement(parent, f"{{{BPMN}}}extensionElements")
        ET.SubElement(ext, f"{{{GALARIS}}}workflow").text = json.dumps(workflow.model_dump(exclude={"nodes", "flows", "io_specification", "local_properties"}))
        if parent is process:
            if workflow.io_specification is not None:
                write_io_specification(parent, workflow.io_specification, f"{{{BPMN}}}", namespace)
            for prop in properties.values():
                write_property(parent, prop)
        collections: dict[str, str] = {}
        owner = "" if parent is process else parent.get("id")
        for declaration, scope in data_objects.values():
            if scope == owner:
                data = declaration.binding
                ET.SubElement(parent, f"{{{BPMN}}}dataObject", {"id": data.ref, "name": data.name, "isCollection": "true",
                    "itemSubjectRef": "item:" + data.item.item_ref, "xmlns:item": declaration.item_namespace or namespace})
        for node in workflow.nodes:
            if node.call_data is not None and node.call_data.collections:
                continue
            settings = node.multi_instance
            names: list[str] = []
            if isinstance(settings, MultiInstanceCollection):
                names.append(settings.array_variable)
            if settings is not None and settings.output is not None:
                names.append(settings.output.array_variable)
            for name in names:
                if name in collections:
                    continue
                collections[name] = identifier("Collection_" + name)
                ET.SubElement(parent, f"{{{BPMN}}}dataObject",
                    {"id": collections[name], "name": name, "isCollection": "true"})
        for node in workflow.nodes:
            tag = ("transaction" if node.transaction is not None else "subProcess" if node.body else "serviceTask" if node.kind == "rest"
                else "scriptTask" if node.kind in PYTHON_ACTIVITY_KINDS else _TAGS_BACK[node.kind])
            element = ET.SubElement(parent, f"{{{BPMN}}}{tag}", {"id": node.id, "name": node.title})
            if node.transaction is not None and node.transaction.method is not None:
                element.set("method", node.transaction.method)
            if node.instantiate:
                element.set("instantiate", "true")
            if node.parallel_event_gateway:
                element.set("eventGatewayType", "Parallel")
            if (called := node.called_element) is not None:
                if called.namespace is None:
                    element.set("calledElement", called.name)
                else:
                    element.set("xmlns:called", called.namespace)
                    element.set("calledElement", "called:" + called.name)
            if workflow.synchronizes_all_inputs(node) or node.conditional_gateway is not None:
                direction = _gateway_direction(len(workflow.incoming(node.id)), len(workflow.outgoing(node.id)))
                if direction != "Unspecified":
                    element.set("gatewayDirection", direction)
            if (gateway := node.conditional_gateway) is not None:
                if gateway.default_flow is not None:
                    element.set("default", gateway.default_flow)
            elif node.default_flow is not None:
                element.set("default", node.default_flow)
            if node.event_subprocess:
                element.set("triggeredByEvent", "true")
            if node.is_for_compensation:
                element.set("isForCompensation", "true")
            extension = ET.SubElement(element, f"{{{BPMN}}}extensionElements")
            ET.SubElement(extension, f"{{{GALARIS}}}variables").text = json.dumps({"inputs": node.inputs, "outputs": node.outputs})
            config = node.config.copy()
            if node.synchronization is not None:
                config["synchronization"] = node.synchronization.model_dump(mode="json")
            if node.kind in {"for", "while"} and node.multi_instance is None and node.standard_loop is None:
                config["loop_kind"] = node.kind
            if node.kind in {"rest", "foreach"} or node.kind in PYTHON_ACTIVITY_KINDS:
                config["activity_kind"] = node.kind
            if node.end_event == "terminate":
                write_end_control(element, "terminate", None)
            if node.signal_data is not None:
                write_event_data(element, node.signal_data, bpmn=f"{{{BPMN}}}", namespace=namespace,
                    sending=node.sends_signal, event=True)
            if (signal := node.signal) is not None:
                ET.SubElement(element, f"{{{BPMN}}}signalEventDefinition", {"signalRef": "signal:" + signal.reference.id,
                    "xmlns:signal": namespace})
            if (completion_signal := node.completion_signal) is not None:
                if (reference := completion_signal.reference) is None:
                    attributes = {"id": completion_signal.id} if completion_signal.id is not None else {}
                    ET.SubElement(element, f"{{{BPMN}}}signalEventDefinition", attributes)
                else:
                    ET.SubElement(element, f"{{{BPMN}}}eventDefinitionRef",
                        {"xmlns:completion": reference.namespace}).text = "completion:" + reference.id
            if (link := node.link_event) is not None:
                write_link_event(element, link)
            if (escalation := node.escalation_event) is not None:
                if node.escalation_data is not None:
                    write_event_data(element, node.escalation_data, bpmn=f"{{{BPMN}}}", namespace=namespace,
                        sending=node.throws_escalation, event=True)
                if (reference := escalation.reference) is not None:
                    ET.SubElement(element, f"{{{BPMN}}}eventDefinitionRef",
                        {"xmlns:escalation": reference.namespace}).text = "escalation:" + reference.id
                else:
                    write_escalation(element, escalation.id, escalation.escalation.reference if escalation.escalation is not None else None)
            if node.start_event not in {None, "compensation"} and parent.tag == f"{{{BPMN}}}subProcess":
                element.set("isInterrupting", "true" if node.start_interrupting else "false")
            if node.start_event == "error":
                write_error(element, node)
            if node.end_event == "error":
                write_error(element, node)
            if (compensation := node.compensation_event) is not None:
                if compensation.reference is not None:
                    ET.SubElement(element, f"{{{BPMN}}}eventDefinitionRef", {"xmlns:compensation": compensation.reference.namespace}).text = (
                        "compensation:" + compensation.reference.id)
                else:
                    write_compensation(element, compensation, compensation.id)
            if (cancel := node.cancel_event) is not None:
                if cancel.reference is not None:
                    ET.SubElement(element, f"{{{BPMN}}}eventDefinitionRef", {"xmlns:cancel": cancel.reference.namespace}).text = (
                        "cancel:" + cancel.reference.id)
                else:
                    write_end_control(element, "cancel", cancel.id)
            if node.kind in {"timer", "timer_boundary"} or node.start_event == "timer":
                write_timer_definition(element, TimerSettings.model_validate(config))
                config.pop("timer_expression", None)
            if node.message_event:
                if node.message_data is not None:
                    write_event_data(element, node.message_data, bpmn=f"{{{BPMN}}}", namespace=namespace,
                        sending=node.sends_message, event=True)
                if node.message is None:
                    identity = identifier("Message_" + node.id)
                    root.insert(0, ET.Element(f"{{{BPMN}}}message", {"id": identity, "name": str(config["event_name"])}))
                    ET.SubElement(element, f"{{{BPMN}}}messageEventDefinition", {"messageRef": identity})
                else:
                    ET.SubElement(element, f"{{{BPMN}}}messageEventDefinition",
                        {"messageRef": "message:" + node.message.reference.id, "xmlns:message": namespace})
            if node.multiple_triggers:
                if node.parallel_multiple:
                    element.set("parallelMultiple", "true")
                write_multiple_event_data(element, [trigger.data for trigger in node.multiple_triggers if trigger.data is not None], sending=False)
                for trigger in node.multiple_triggers:
                    if trigger.definition_ref is not None:
                        write_event_reference(element, trigger.definition_ref)
                    elif isinstance(trigger, TimerEventAlternative):
                        write_timer_definition(element, trigger.timer, trigger.definition_id)
                    else:
                        write_message_or_signal(element, trigger)
            if results := node.multiple_results:
                write_multiple_event_data(element, [result.data for result in results if result.data is not None], sending=True)
                for result in results:
                    if isinstance(result, MultipleLinkResult):
                        write_link_event(element, result.link)
                    elif (reference := result.definition_ref) is not None:
                        write_event_reference(element, reference)
                    elif isinstance(result, MultipleEndEscalation):
                        write_escalation(element, result.definition_id, result.escalation.reference)
                    elif isinstance(result, MultipleEndError):
                        write_error_definition(element, result.definition_id, result.error.reference)
                    elif isinstance(result, MultipleEndCompensation):
                        write_compensation(element, result.compensation, result.definition_id)
                    elif isinstance(result, MultipleEndTerminate):
                        write_end_control(element, "terminate", result.definition_id)
                    elif isinstance(result, MultipleEndCancel):
                        write_end_control(element, "cancel", result.definition_id)
                    else:
                        write_message_or_signal(element, result)
            if node.kind in MESSAGE_TASK_KINDS and node.message is not None:
                element.set("messageRef", "message:" + node.message.reference.id)
                element.set("xmlns:message", namespace)
                element.set("implementation", "##unspecified")
                if node.message_data is not None:
                    write_event_data(element, node.message_data, bpmn=f"{{{BPMN}}}", namespace=namespace,
                        sending=node.kind == "send_task")
            if node.kind in BOUNDARY_KINDS:
                attachment = workflow.incoming(node.id)[0]
                element.set("attachedToRef", attachment.source)
                config["boundary_flow"] = attachment.id
                if node.kind == "error_boundary":
                    write_error(element, node)
                else:
                    element.set("cancelActivity", "true" if node.cancel_activity else "false")
            ET.SubElement(extension, f"{{{GALARIS}}}config").text = json.dumps(config, ensure_ascii=False, allow_nan=False)
            if node.conditional_gateway is not None:
                for flow in workflow.incoming(node.id):
                    ET.SubElement(element, f"{{{BPMN}}}incoming").text = flow.id
                for flow in workflow.outgoing(node.id):
                    ET.SubElement(element, f"{{{BPMN}}}outgoing").text = flow.id
            activation = node.complex_gateway.activation if node.complex_gateway is not None else None
            if (synchronization := node.synchronization) is not None and synchronization.gateway_kind == "complex":
                activation = EventExpression(expression=synchronization.activation(workflow.incoming(node.id)))
            if activation is not None:
                write_formal_expression(element, f"{{{BPMN}}}activationCondition", activation.expression,
                    activation.expression_ref, activation.namespaces, formal_type=True)
            if node.call_data is not None:
                write_call_data(element, node.call_data, f"{{{BPMN}}}", namespace)
            if node.human_performer is not None:
                write_human_performer(element, node.human_performer, f"{{{BPMN}}}")
            if node.body is not None:
                for prop in node.body.local_properties:
                    write_property(element, prop.binding)
            if (multi_instance := node.multi_instance) is not None:
                bpmn = f"{{{BPMN}}}"
                binding_input = multi_instance if isinstance(multi_instance, MultiInstanceCollection) else None
                binding_output = multi_instance.output
                bindings = {kind: binding for kind, binding in (("Input", binding_input), ("Output", binding_output))
                    if binding is not None}
                call_collections = {}
                if node.call_data is not None:
                    call_collections = {kind: loop for kind, loop in (
                        ("Input", node.call_data.collection_input), ("Output", node.call_data.collection_output))
                        if loop is not None}
                refs = {kind: (call_collections[kind].port_ref if kind in call_collections else collections[binding.array_variable])
                    for kind, binding in bindings.items()}
                if node.body is None and bindings and not call_collections:
                    io = ET.SubElement(element, bpmn + "ioSpecification")
                    for kind, binding in bindings.items():
                        refs[kind] = identifier(kind + "_" + node.id)
                        ET.SubElement(io, bpmn + "data" + kind,
                            {"id": refs[kind], "name": binding.array_variable, "isCollection": "true"})
                    for kind in ("Input", "Output"):
                        io_set = ET.SubElement(io, bpmn + kind.lower() + "Set")
                        if kind in refs:
                            ET.SubElement(io_set, bpmn + "data" + kind + "Refs").text = refs[kind]
                    for kind, binding in bindings.items():
                        external, internal = collections[binding.array_variable], refs[kind]
                        source, target = (external, internal) if kind == "Input" else (internal, external)
                        association = ET.SubElement(element, bpmn + "data" + kind + "Association")
                        ET.SubElement(association, bpmn + "sourceRef").text = source
                        ET.SubElement(association, bpmn + "targetRef").text = target
                marker = ET.Element(f"{{{BPMN}}}multiInstanceLoopCharacteristics",
                    {"isSequential": "true" if multi_instance.is_sequential else "false"})
                notification = multi_instance.notification
                if notification is not None:
                    marker.set("behavior", notification.behavior)
                if isinstance(notification, MultiInstanceNotification) and notification.event is not None:
                    attribute = "oneBehaviorEventRef" if notification.behavior == "One" else "noneBehaviorEventRef"
                    marker.set("xmlns:completion", notification.event.namespace)
                    marker.set(attribute, "completion:" + notification.event.id)
                if isinstance(multi_instance, MultiInstanceCardinality):
                    ET.SubElement(marker, f"{{{BPMN}}}loopCardinality",
                        {f"{{{XSI}}}type": "bpmn:tFormalExpression"}).text = str(multi_instance.cardinality)
                elif isinstance(multi_instance, MultiInstanceVariableCardinality):
                    ET.SubElement(marker, f"{{{BPMN}}}loopCardinality",
                        {f"{{{XSI}}}type": "bpmn:tFormalExpression", "language": XPATH}).text = f"number(${multi_instance.count_variable})"
                elif isinstance(multi_instance, MultiInstanceExpressionCardinality):
                    expression = multi_instance.cardinality_expression
                    write_formal_expression(marker, bpmn + "loopCardinality", expression.expression,
                        expression.expression_ref, expression.namespaces, formal_type=True)
                for kind, ref in refs.items():
                    ET.SubElement(marker, bpmn + "loopData" + kind + "Ref").text = ref
                for kind, binding in bindings.items():
                    if (loop := call_collections.get(kind)) is not None:
                        item = loop.item
                        attributes = {"id": item.id, "name": item.name, "itemSubjectRef": "item:" + item.item.item_ref,
                            "xmlns:item": item.item_namespace or namespace}
                    else:
                        attributes = {"id": identifier(kind + "Item_" + node.id), "name": binding.item_variable}
                    ET.SubElement(marker, bpmn + kind.lower() + "DataItem", attributes)
                if isinstance(notification, MultiInstanceComplexBehavior):
                    for rule in notification.rules:
                        definition = ET.SubElement(marker, bpmn + "complexBehaviorDefinition", {"id": rule.id} if rule.id else {})
                        condition = rule.condition
                        write_formal_expression(definition, bpmn + "condition", condition.expression,
                            condition.expression_ref, condition.namespaces)
                        attributes = {key: value for key, value in (("id", rule.event_id), ("name", rule.event_name)) if value is not None}
                        throw = ET.SubElement(definition, bpmn + "event", attributes)
                        if rule.data is not None:
                            write_event_data(throw, rule.data, bpmn=bpmn, namespace=namespace, sending=True, event=True)
                        if (reference := rule.definition_ref) is not None:
                            ET.SubElement(throw, bpmn + "eventDefinitionRef",
                                {"xmlns:completion": reference.namespace}).text = "completion:" + reference.id
                        else:
                            if isinstance(rule, MultiInstanceSignalRule):
                                prefix, reference = "signal", rule.signal.reference
                            elif isinstance(rule, MultiInstanceMessageRule):
                                prefix, reference = "message", rule.message.reference
                            elif isinstance(rule, MultiInstanceEscalationRule):
                                prefix, reference = "escalation", rule.escalation.reference
                            else:
                                prefix, reference = "error", rule.error.reference
                            attributes = {prefix + "Ref": prefix + ":" + reference.id, "xmlns:" + prefix: reference.namespace}
                            if rule.definition_id is not None:
                                attributes["id"] = rule.definition_id
                            ET.SubElement(throw, bpmn + prefix + "EventDefinition", attributes)
                if multi_instance.completion_after is not None:
                    ET.SubElement(marker, f"{{{BPMN}}}completionCondition",
                        {f"{{{XSI}}}type": "bpmn:tFormalExpression", "language": XPATH}
                    ).text = f"$numberOfCompletedInstances >= {multi_instance.completion_after}"
                elif (condition := multi_instance.completion_condition) is not None:
                    write_formal_expression(marker, bpmn + "completionCondition", condition.expression,
                        condition.expression_ref, condition.namespaces, formal_type=True)
                element.append(marker)
            if (standard_loop := node.standard_loop) is not None:
                attributes = {"testBefore": "true"} if standard_loop.test_before else {}
                if standard_loop.maximum is not None:
                    attributes["loopMaximum"] = str(standard_loop.maximum)
                marker = ET.SubElement(element, f"{{{BPMN}}}standardLoopCharacteristics", attributes)
                ET.SubElement(marker, f"{{{BPMN}}}loopCondition",
                    {f"{{{XSI}}}type": "bpmn:tFormalExpression", "language": XPATH}).text = standard_loop.condition
            if node.body:
                write(element, node.body)
            shape = ET.SubElement(plane, f"{{{DI}}}BPMNShape", {"id": identifier("Shape_" + node.id), "bpmnElement": node.id})
            if node.exclusive_gateway is not None:
                shape.set("isMarkerVisible", str(node.exclusive_gateway.marker_visible).lower())
            if node.body is not None and (node.kind == "subprocess" or multi_instance is not None or standard_loop is not None):
                shape.set("isExpanded", "false")
            x, y, width, height = diagram_bounds(workflow, node)
            if node.diagram_width is not None:
                shape.set(DI_EDITOR_LAYOUT, "true")
            ET.SubElement(shape, f"{{{DC}}}Bounds", {"x": str(x), "y": str(y), "width": str(width), "height": str(height)})
        for flow in sorted(workflow.flows, key=lambda item: item.compensation_association):
            if workflow.node(flow.target).kind in BOUNDARY_KINDS:
                continue
            attributes = {"id": flow.id, "sourceRef": flow.source, "targetRef": flow.target}
            if flow.compensation_association:
                attributes["associationDirection"] = "One"
            tag = "association" if flow.compensation_association else "sequenceFlow"
            element = ET.SubElement(parent, f"{{{BPMN}}}{tag}", attributes)
            if flow.loop_return is not None or flow.foreach_branch is not None or flow.called_start_event_id is not None:
                extension = ET.SubElement(element, f"{{{BPMN}}}extensionElements")
                if flow.loop_return is not None:
                    ET.SubElement(extension, f"{{{GALARIS}}}loopReturn").text = flow.loop_return.model_dump_json()
                if flow.foreach_branch is not None:
                    ET.SubElement(extension, f"{{{GALARIS}}}foreachBranch").text = flow.foreach_branch
                if flow.called_start_event_id is not None:
                    ET.SubElement(extension, f"{{{GALARIS}}}calledStartEvent").text = flow.called_start_event_id
            source, target = workflow.node(flow.source), workflow.node(flow.target)
            condition = (SYNCHRONIZATION_OUTPUT if source.synchronization is not None
                and source.synchronization.gateway_kind == "complex" else flow.condition)
            if condition is not None:
                formal = source.conditional_gateway is not None or source.is_activity
                attributes = {f"{{{XSI}}}type": "bpmn:tFormalExpression", "language": XPATH} if formal else {}
                ET.SubElement(element, f"{{{BPMN}}}conditionExpression", attributes).text = condition
            edge = ET.SubElement(plane, f"{{{DI}}}BPMNEdge", {"id": identifier("Edge_" + flow.id), "bpmnElement": flow.id})
            if flow.waypoints is not None:
                edge.set(DI_EDITOR_LAYOUT, "true")
                for point in flow.waypoints:
                    ET.SubElement(edge, f"{{{DD}}}waypoint", {"x": str(point.x), "y": str(point.y)})
                continue
            if flow.id in returns:
                sx, sy, sw, sh = diagram_bounds(workflow, source)
                tx, ty, _, th = diagram_bounds(workflow, target)
                if source.default_flow == flow.id:
                    departure = (sx + sw / 2, sy + sh)
                    turn = departure[0]
                else:
                    departure = (sx + sw, sy + sh * activity_conditions.get(flow.id, .5))
                    turn = departure[0] + 16
                points = (departure, (turn, departure[1]), (turn, return_baseline),
                    (tx - 16, return_baseline), (tx - 16, ty + th / 2), (tx, ty + th / 2))
                for x, y in points:
                    ET.SubElement(edge, f"{{{DD}}}waypoint", {"x": str(x), "y": str(y)})
                continue
            if source.id in routed_activities:
                sx, sy, sw, sh = diagram_bounds(workflow, source)
                tx, ty, tw, th = diagram_bounds(workflow, target)
                rightwards = tx >= sx
                finish = (tx if rightwards else tx + tw, ty + th / 2)
                if source.default_flow == flow.id:
                    center = sx + sw / 2
                    baseline = max(sy + sh, ty + th) + 16
                    turn = finish[0] + (-12 if rightwards else 12)
                    points = ((center, sy + sh), (center, baseline), (turn, baseline), (turn, finish[1]), finish)
                else:
                    departure = (sx + sw if rightwards else sx, sy + sh * activity_conditions.get(flow.id, .5))
                    points = (departure, finish)
                for x, y in points:
                    ET.SubElement(edge, f"{{{DD}}}waypoint", {"x": str(x), "y": str(y)})
                continue
            for node in (source, target):
                x, y, width, height = diagram_bounds(workflow, node)
                point_x = x + width / 2
                if node.kind in ATTACHED_EVENT_KINDS:
                    point_x = x if target.x + 80 < point_x else x + width
                elif (node.kind in PASS_THROUGH_EVENTS or node.kind == "multiple_throw" or node.signal is not None or node.message is not None and node.kind not in MESSAGE_TASK_KINDS
                        or workflow.synchronizes_all_inputs(node) or node.conditional_gateway is not None):
                    other = target if node.id == source.id else source
                    point_x = x if other.x < point_x else x + width
                ET.SubElement(edge, f"{{{DD}}}waypoint", {"x": str(point_x), "y": str(y + height / 2)})

    write(process, graph)
    xml = ET.tostring(root, encoding="unicode")
    validate_bpmn_schema(xml, "the generated process")
    return xml
