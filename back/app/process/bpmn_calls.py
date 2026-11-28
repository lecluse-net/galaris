"""Resolve Call Activity targets from the caller's admitted BPMN revision."""

from collections import deque
from dataclasses import dataclass
from xml.dom.minidom import parseString

from pydantic import BaseModel, ConfigDict, Field

from .bpmn import BPMN, GALARIS, CalledElement, Node, Workflow, selected_variables, subprocess_entries
from .bpmn_document import child_elements, document_root, select_model_document
from .bpmn_imports import BpmnImports, snapshot_sources
from .models import BpmnSources, ProcessRun
from .values import Variable, validate_declarations

MAX_CALL_DEPTH = 32


class CallOutputs(BaseModel):
    model_config = ConfigDict(extra="forbid")

    outputs: list[Variable] = Field(max_length=500)

    @classmethod
    def from_node(cls, graph: Workflow, node: Node) -> "CallOutputs":
        return cls(outputs=selected_variables(graph, node.outputs))

    def validate_against(self, target: Workflow, executable: bool | None) -> None:
        if executable is False or not target.typed:
            raise ValueError("The called process must be executable and use typed variables")
        if target.io_specification is not None and target.io_specification.has_variants:
            raise ValueError("The called process requires an explicit BPMN I/O set")
        target.select_start_event()
        child_outputs = {variable.name: variable for variable in selected_variables(target, target.outputs)}
        for variable in self.outputs:
            if (source := child_outputs.get(variable.name)) is None or not _accepts(variable, source):
                raise ValueError(f"Incompatible output variable {variable.name}")

    def validate_declarations(self) -> None:
        validate_declarations(self.outputs, path="call.outputs")

    def conditional_outputs(self, target: Workflow) -> dict[str, list[str]]:
        """Describe selected outputs omitted by reachable successful End Events."""
        if not self.outputs or target.io_specification is not None:
            return {}
        entry = target.select_start_event()
        entries = [entry.id] if entry is not None else subprocess_entries(target)
        successors: dict[str, list[str]] = {}
        for flow in target.flows:
            if not flow.compensation_association:
                successors.setdefault(flow.source, []).append(flow.target)
        for source, destination in target.link_targets().items():
            successors.setdefault(source, []).append(destination)
        reached: set[str] = set()
        pending = entries.copy()
        while pending:
            key = pending.pop()
            if key in reached:
                continue
            reached.add(key)
            pending.extend(successors.get(key, ()))
        endings = [node for node in target.nodes if node.id in reached and node.kind == "end"
            and node.end_event not in {"error", "cancel"}]
        if len(endings) < 2:
            return {}
        requested = {variable.name for variable in self.outputs}
        guarantees = {key: set[str]() for key in reached}
        predecessors: dict[str, set[str]] = {}
        for source in reached:
            for successor in successors.get(source, ()):
                predecessors.setdefault(successor, set()).add(source)
        pending_guarantees: deque[str] = deque()
        for end in endings:
            guarantees[end.id] = requested.intersection(end.outputs)
            if guarantees[end.id]:
                pending_guarantees.append(end.id)
        parallel = {node.id for node in target.nodes if node.kind == "parallel"}
        if any(end.end_event == "terminate" for end in endings):
            parallel.clear()
        while pending_guarantees:
            for source in predecessors.get(pending_guarantees.popleft(), ()):
                branches = [guarantees[successor] for successor in successors[source]]
                first, *others = branches
                names = first.union(*others) if source in parallel else first.intersection(*others)
                if names - guarantees[source]:
                    guarantees[source].update(names)
                    pending_guarantees.append(source)
        return {variable.name: omitted for variable in self.outputs if not any(variable.name in guarantees[key] for key in entries)
            if (omitted := [node.title or node.id for node in endings if variable.name not in node.outputs])}


class MissingCallInputs(ValueError):
    def __init__(self, title: str, variables: list[Variable]) -> None:
        self.title = title
        self.variables = variables
        super().__init__("Missing input variables: " + ", ".join(variable.name for variable in variables))


def _accepts(destination: Variable, source: Variable) -> bool:
    mime = destination.mime_type
    return (
        destination.type == source.type
        and (destination.nullable or not source.nullable)
        and (destination.document_format is None or destination.document_format == source.document_format)
        and (mime is None or source.mime_type == mime or (
            mime.endswith("/*") and source.mime_type is not None and source.mime_type.startswith(mime[:-1])
        ))
    )


@dataclass(frozen=True, slots=True)
class FrozenCall:
    definition_id: int
    revision: int
    xml: str
    title: str
    sources: BpmnSources | None


def resolve_called_process(run: ProcessRun, activity: str, reference: CalledElement) -> FrozenCall | None:
    definition = run.launch_snapshot["definition"]
    xml: str = definition["xml"]
    sources = snapshot_sources(definition)
    root = document_root(parseString(xml))
    namespace = root.getAttribute("targetNamespace")
    declared = reference.namespace
    if declared == BPMN and namespace != BPMN:
        # Older snapshots assigned the XML default namespace to an unprefixed calledElement.
        original = next((node for node in root.getElementsByTagNameNS(BPMN, "callActivity")
            if node.getAttribute("id") == activity), None)
        if original is not None and original.getAttribute("calledElement").strip() == reference.name:
            declared = None
    if sources is not None and sources["imports"]:
        bundle = BpmnImports(root, xml, sources["imports"], sources["location"])
        target = bundle.resolve(root, reference.name, declared)
    else:
        bundle = None
        target = next((element for element in child_elements(root, BPMN)
            if element.getAttribute("id") == reference.name), None) if declared in {None, namespace} else None
    if target is None:
        return None
    owner = document_root(target)
    if target.localName != "process" or target.parentNode is not owner:
        raise ValueError(f"BPMN calledElement {reference.name} must identify a supported Process or Global Task")
    if owner is not root:
        assert bundle is not None
        xml, sources = bundle.select_document(owner)
    title = target.getAttribute("name") or reference.name
    return FrozenCall(run.process_id, definition["revision"], select_model_document(xml, reference.name), title, sources)


def retry_called_process(run: ProcessRun) -> FrozenCall | None:
    if not run.launch_snapshot.get("called_process"):
        return None
    definition = run.launch_snapshot["definition"]
    return FrozenCall(run.process_id, definition["revision"], definition["xml"],
        run.launch_snapshot["process_label"], snapshot_sources(definition))


def called_process_identity(xml: str) -> tuple[str, str]:
    root = document_root(parseString(xml))
    identity = root.getAttributeNS(GALARIS, "processRef")
    if not identity:
        processes = child_elements(root, BPMN, "process")
        if len(processes) == 1:
            identity = processes[0].getAttribute("id")
    if not identity:
        raise ValueError("The called BPMN process has no stable identifier")
    return root.getAttribute("targetNamespace"), identity


def current_called_process(previous: FrozenCall, definition: dict[str, object]) -> FrozenCall:
    """Find the same callable process in the current BPMN package for a new run."""
    namespace, identity = called_process_identity(previous.xml)
    xml, revision = definition["xml"], definition["revision"]
    assert isinstance(xml, str) and isinstance(revision, int)
    sources = snapshot_sources(definition)
    root = document_root(parseString(xml))
    if sources is not None and sources["imports"]:
        bundle = BpmnImports(root, xml, sources["imports"], sources["location"])
        target = bundle.resolve(root, identity, namespace)
        if target is not None and document_root(target) is not root:
            xml, sources = bundle.select_document(document_root(target))
    else:
        target = next((element for element in child_elements(root, BPMN, "process")
            if element.getAttribute("id") == identity), None) if root.getAttribute("targetNamespace") == namespace else None
    if target is None or target.localName != "process" or target.parentNode is not document_root(target):
        raise ValueError(f"The called BPMN process {identity} is no longer available in the current definition")
    return FrozenCall(previous.definition_id, revision, select_model_document(xml, identity),
        target.getAttribute("name") or identity, sources)
