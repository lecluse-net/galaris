"""Executable bindings for reusable atomic BPMN task definitions."""

from collections.abc import Callable
import re
from textwrap import dedent
from typing import Any, Literal, cast
from xml.etree import ElementTree as ET

from pydantic import BaseModel, ConfigDict, Field, model_validator

from .bpmn_call_io import IOSpecification, read_io_specification, write_io_specification
from .bpmn_event_data import EventExpression, EventItem, matches_payload, write_formal_expression
from .bpmn_xpath import AssociationContext
from .values import TypedValue, Variable, external_patch, unwrap, validate_values


GlobalTaskKind = Literal["globalTask", "globalManualTask", "globalScriptTask", "globalUserTask", "globalBusinessRuleTask"]
GLOBAL_TASK_KINDS = frozenset({"globalTask", "globalManualTask", "globalScriptTask", "globalUserTask", "globalBusinessRuleTask"})
PYTHON_SCRIPT_LANGUAGES = frozenset({"text/x-python", "application/x-python-code"})
RULE_SERVICE_IMPLEMENTATION = "urn:galaris:workflow-tool:"
_ROLE_TAGS = frozenset({"resourceRole", "performer", "humanPerformer", "potentialOwner"})


class HumanPerformer(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str | None = None
    name: str | None = None
    assignment_id: str | None = None
    expression: EventExpression

    @property
    def xml_ids(self) -> list[str]:
        return [identity for identity in (self.id, self.assignment_id, self.expression.expression_ref) if identity is not None]

    def select_actor(self, spec: IOSpecification | None, inputs: dict[str, Any]) -> str:
        context = AssociationContext({}, {}, None)
        for port in spec.inputs if spec is not None else ():
            if port.name in inputs:
                context.add_input(port.id, port.name, unwrap(inputs[port.name]))
        selected = context.value(self.expression.xpath)
        if not isinstance(selected, str) or not selected.strip():
            raise ValueError("BPMN Human Performer must select one human actor")
        return selected.strip()


def read_human_performer(element: ET.Element, bpmn: str,
                         read_expression: Callable[[ET.Element], EventExpression]) -> HumanPerformer | None:
    roles = [role for role in element if role.tag in {bpmn + tag for tag in _ROLE_TAGS}]
    if not roles:
        return None
    role = roles[0]
    if (len(roles) != 1 or role.tag != bpmn + "humanPerformer" or set(role.attrib) - {"id", "name"}
            or [child.tag for child in role] != [bpmn + "resourceAssignmentExpression"]
            or set(role[0].attrib) - {"id"} or [child.tag for child in role[0]] != [bpmn + "expression"]):
        raise ValueError(f"{element.get('id', '')}: use one BPMN Human Performer with a formal XPath assignment")
    return HumanPerformer(id=role.get("id"), name=role.get("name"), assignment_id=role[0].get("id"),
        expression=read_expression(role[0][0]))


def write_human_performer(element: ET.Element, performer: HumanPerformer, bpmn: str) -> None:
    attributes = {key: value for key, value in (("id", performer.id), ("name", performer.name)) if value is not None}
    role = ET.SubElement(element, bpmn + "humanPerformer", attributes)
    assignment = ET.SubElement(role, bpmn + "resourceAssignmentExpression",
        {"id": performer.assignment_id} if performer.assignment_id is not None else {})
    expression = performer.expression
    write_formal_expression(assignment, bpmn + "expression", expression.expression, expression.expression_ref,
        expression.namespaces, formal_type=True)


class GlobalTask(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str = Field(min_length=1)
    namespace: str = Field(min_length=1)
    kind: GlobalTaskKind
    name: str | None = None
    local: bool
    specification: IOSpecification | None = None
    script_language: str | None = None
    script: str | None = Field(default=None, min_length=1, max_length=100_000)
    instructions: str | None = Field(default=None, exclude_if=lambda value: value is None)
    implementation: str | None = Field(default=None, exclude_if=lambda value: value is None)
    performer: HumanPerformer | None = Field(default=None, exclude_if=lambda value: value is None)

    @model_validator(mode="after")
    def check_script(self) -> "GlobalTask":
        if self.kind != "globalScriptTask" and (self.script_language is not None or self.script is not None):
            raise ValueError("Only a Global Script Task can declare a script")
        if self.script is not None and self.script_language not in PYTHON_SCRIPT_LANGUAGES:
            raise ValueError(f"{self.id}: unsupported BPMN Global Script Task language")
        if self.kind != "globalUserTask" and self.performer is not None:
            raise ValueError(f"{self.id}: only a BPMN Global User Task can have a human performer")
        if self.kind == "globalUserTask" and self.implementation not in {None, "##unspecified"}:
            raise ValueError(f"{self.id}: unsupported BPMN Global User Task implementation")
        if self.kind not in {"globalUserTask", "globalBusinessRuleTask"} and self.implementation is not None:
            raise ValueError(f"{self.id}: unsupported BPMN Global Task implementation")
        if self.kind == "globalBusinessRuleTask" and (self.implementation or "").startswith(RULE_SERVICE_IMPLEMENTATION) and self.rule_operation is None:
            raise ValueError(f"{self.id}: invalid BPMN rule engine Service operation")
        return self

    @property
    def xml_ids(self) -> list[str]:
        return [self.id, *(self.specification.xml_ids if self.specification is not None else []),
            *(self.performer.xml_ids if self.performer is not None else [])]

    @property
    def rule_operation(self) -> str | None:
        implementation = self.implementation or ""
        operation = implementation.removeprefix(RULE_SERVICE_IMPLEMENTATION)
        if (self.kind == "globalBusinessRuleTask" and implementation.startswith(RULE_SERVICE_IMPLEMENTATION)
                and re.fullmatch(r"[A-Za-z_][A-Za-z0-9_.-]{0,127}", operation)):
            return operation
        return None

    def input_values(self, raw: object) -> dict[str, Any]:
        declarations = self.specification.inputs if self.specification is not None else []
        return self._port_values(raw, {port.name: port.item for port in declarations}, "input")

    def output_values(self, raw: object, *, external: bool = False) -> dict[str, Any]:
        declarations = self.specification.outputs if self.specification is not None else []
        return self._port_values(raw, {port.name: port.item for port in declarations}, "output", external=external)

    def _port_values(self, raw: object, ports: dict[str, EventItem], direction: Literal["input", "output"],
                     *, external: bool = False) -> dict[str, Any]:
        path = f"{self.id}.{direction}"
        if external:
            declarations = [Variable(name=name, type=item.variable_type, nullable=False) for name, item in ports.items()]
            values = external_patch(declarations, raw, path=path)
        else:
            values = validate_values(raw, path=path)
        for name, value in values.items():
            if name not in ports or not matches_payload(TypedValue.model_validate(value), ports[name]):
                raise ValueError(f"{self.id}: incompatible BPMN Global Task {direction} {name}")
        return values


def read_global_task(element: ET.Element, bpmn: str, namespace: str, *, local: bool,
                     read_item: Callable[[ET.Element], tuple[EventItem, str | None]],
                     read_expression: Callable[[ET.Element], EventExpression]) -> GlobalTask | None:
    tag = element.tag.removeprefix(bpmn)
    if tag not in GLOBAL_TASK_KINDS:
        return None
    kind = cast(GlobalTaskKind, tag)
    identity = element.get("id", "")
    allowed = {bpmn + name for name in ("documentation", "extensionElements", "ioSpecification")}
    if kind == "globalScriptTask":
        allowed.add(bpmn + "script")
    performer = None
    instructions = None
    if kind == "globalUserTask":
        performer = read_human_performer(element, bpmn, read_expression)
        allowed.add(bpmn + "humanPerformer")
        instructions = "\n\n".join(text for note in element.findall(bpmn + "documentation")
            if (text := "".join(note.itertext()).strip())) or None
    if any(child.tag not in allowed for child in element):
        raise ValueError(f"{identity}: unsupported BPMN Global Task resources or service bindings")
    scripts = element.findall(bpmn + "script")
    if len(scripts) > 1 or (scripts and (len(scripts[0]) or scripts[0].attrib)):
        raise ValueError(f"{identity}: invalid BPMN Global Script Task")
    source = dedent(scripts[0].text or "").strip() if scripts else None
    return GlobalTask(id=identity, namespace=namespace, kind=kind, name=element.get("name"), local=local,
        specification=read_io_specification(element, bpmn, read_item), script_language=element.get("scriptLanguage"),
        script=source or None, instructions=instructions, implementation=element.get("implementation"), performer=performer)


def write_global_task(root: ET.Element, task: GlobalTask, bpmn: str) -> None:
    attributes = {"id": task.id}
    if task.name is not None:
        attributes["name"] = task.name
    if task.script_language is not None:
        attributes["scriptLanguage"] = task.script_language
    if task.implementation is not None:
        attributes["implementation"] = task.implementation
    element = ET.SubElement(root, bpmn + task.kind, attributes)
    if task.instructions is not None:
        ET.SubElement(element, bpmn + "documentation").text = task.instructions
    if task.specification is not None:
        write_io_specification(element, task.specification, bpmn, task.namespace)
    if task.performer is not None:
        write_human_performer(element, task.performer, bpmn)
    if task.script is not None:
        ET.SubElement(element, bpmn + "script").text = task.script
